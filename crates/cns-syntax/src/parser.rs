//! Hand-written recursive descent, with precedence climbing for expressions.
//!
//! Statements end at a line break. An expression continues onto the next line
//! if that line starts with a binary operator other than `-`, or anywhere
//! inside parentheses or square brackets.

use std::collections::HashSet;

use crate::ast::*;
use crate::derive::{Code, NEW_SQL, TO_SQL};
use crate::lexer::{self, StrTok, Tok, Token};
use crate::{Diagnostic, Span};

/// Nesting limit for blocks and expressions.
const MAX_DEPTH: u32 = 100;
/// Height limit for expression trees; long `a + b + c ...` chains are tall.
const MAX_HEIGHT: u32 = 250;

/// What can stand next to others in a file.
const ITEM: &str = "a function, struct, enum, trait or constant";
/// Words set aside for features that do not exist yet.
const RESERVED: &[&str] = &["actor"];
/// Stands before a block, and is no name. The other new words, `extern` and `type`, still are.
const UNSAFE: &str = "unsafe";

/// Marks that an error was already added to the diagnostics.
struct Reported;
type Parse<T> = Result<T, Reported>;

/// `in_std` allows functions without a body, which are part of the VM.
pub fn parse(tokens: &[Token], in_std: bool, diags: &mut Vec<Diagnostic>) -> File {
    parse_all(tokens, in_std, diags).0
}

/// Which of the tokens are the `<` and `>` of a type, and do not compare anything.
pub fn type_brackets(
    tokens: &[Token],
    in_std: bool,
    diags: &mut Vec<Diagnostic>,
) -> HashSet<usize> {
    parse_all(tokens, in_std, diags).1
}

/// The names of the tests in a file and where they are, also if there are mistakes in it.
pub fn tests_in(text: &str) -> Vec<(String, Span)> {
    let tokens = lexer::lex(text, 0, &mut Vec::new());
    let tests = tokens.windows(2).filter_map(|pair| {
        // Nowhere else can a String come after a name.
        let (Tok::Ident(word), Tok::Str(name)) = (&pair[0].tok, &pair[1].tok) else {
            return None;
        };
        match &name[..] {
            [StrTok::Text(name)] if word == "test" && !name.trim().is_empty() => {
                Some((name.clone(), pair[0].span.to(pair[1].span)))
            }
            _ => None,
        }
    });
    tests.collect()
}

fn parse_all(
    tokens: &[Token],
    in_std: bool,
    diags: &mut Vec<Diagnostic>,
) -> (File, HashSet<usize>) {
    let mut p = Parser {
        in_std,
        tokens,
        pos: 0,
        depth: 0,
        parens: 0,
        header: false,
        tallest: 0,
        type_brackets: HashSet::new(),
        diags,
    };
    let mut file = File::default();
    while p.peek() != &Tok::Eof {
        let start = p.pos;
        let item = if p.peek() == &Tok::Import {
            let File {
                structs,
                enums,
                traits,
                funcs,
                constants,
                ..
            } = &file;
            let types = structs.len() + enums.len() + traits.len();
            let late = types + funcs.len() + constants.len() > 0;
            p.import(late).map(|i| file.imports.push(i))
        } else if p.is_test() {
            p.test().map(|t| file.tests.push(t))
        } else if p.is_extern() {
            p.external(&mut file)
        } else {
            let public = p.eat(&Tok::Pub);
            match p.peek() {
                Tok::Struct => p.structure(public).map(|s| file.structs.push(s)),
                Tok::Enum => p.enumeration(public).map(|e| file.enums.push(e)),
                Tok::Trait => p.trait_item(public).map(|t| file.traits.push(t)),
                Tok::Const => p.constant(public).map(|c| file.constants.push(c)),
                _ => p.func(public, false).map(|f| file.funcs.push(f)),
            }
        };
        match item {
            Ok(()) => {}
            Err(Reported) => {
                p.reset(0);
                p.skip_item(start);
            }
        }
    }
    (file, p.type_brackets)
}

struct Parser<'t, 'd> {
    in_std: bool,
    /// Always ends with `Eof`.
    tokens: &'t [Token],
    pos: usize,
    depth: u32,
    /// How many parentheses or square brackets we are inside; line breaks are
    /// ignored there.
    parens: u32,
    /// True in the header of `if`, `while` and `for`, where `{` starts the
    /// body and so cannot start a struct value.
    header: bool,
    /// The height of the tallest expression so far. `match` needs this because
    /// its arms may hold whole blocks.
    tallest: u32,
    /// Where there is a `<` or `>` of a type. Only right if there are no mistakes.
    type_brackets: HashSet<usize>,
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

    /// Forgets the context of an abandoned item or statement.
    fn reset(&mut self, depth: u32) {
        self.depth = depth;
        self.parens = 0;
        self.header = false;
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
        } else if self.peek() == &Tok::Take && wanted == "an expression" {
            diag = diag.help("only the function says `take`; pass the value as usual");
        } else if self.peek() == &Tok::Amp {
            diag = diag.help("there are no references, see `mut` and `take` parameters");
        } else if matches!(self.peek(), Tok::Fn | Tok::Pipe | Tok::OrOr)
            && wanted == "an expression"
        {
            diag = diag.help(
                "every function has a name: declare it next to the others, and write its name here",
            );
        } else if matches!(self.peek(), Tok::Mut | Tok::Take) && wanted == "a parameter name" {
            diag = diag.help("this goes before the type, as in `user: mut User`");
        } else if self.peek() == &Tok::This && wanted == "a parameter name" {
            diag = diag.help("`self` goes first, as in `fn rename(mut self, name: String)`");
        } else if self.peek() == &Tok::Private && wanted == ITEM {
            diag = diag.help("leave this out: only what is marked with `pub` is not private");
        } else if self.peek() == &Tok::Const {
            diag = diag.help("a constant stands next to functions; in here, use `let`");
        } else if self.peek() == &Tok::Mut && wanted == "a variable name" {
            diag = diag.help("a variable that can change is declared with `var`");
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
        self.deeper()?;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn deeper(&mut self) -> Parse<()> {
        if self.depth == MAX_DEPTH {
            return self.fail(Diagnostic::new(
                "E0202",
                self.span(),
                "code is nested too deeply",
                "split this into smaller functions",
            ));
        }
        self.depth += 1;
        Ok(())
    }

    // Items

    /// How many braces were opened since `start` and not closed yet.
    fn open_braces(&self, start: usize) -> u32 {
        let passed = self.tokens[start..self.pos].iter();
        passed.fold(0, |open: u32, token| match token.tok {
            Tok::LBrace => open + 1,
            Tok::RBrace => open.saturating_sub(1),
            _ => open,
        })
    }

    /// After an error, moves to the next line outside any braces.
    fn skip_item(&mut self, start: usize) {
        let mut braces = self.open_braces(start);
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

    /// `import shop/orders as o`. This is `late` if something was defined before it.
    fn import(&mut self, late: bool) -> Parse<Import> {
        let keyword = self.advance().span;
        let first = self.ident("the name of a module")?;
        let mut path = first.name.clone();
        let mut span = first.span;
        let mut name = first;
        while self.eat(&Tok::Slash) {
            name = self.ident("the name of a module")?;
            path.push('/');
            path.push_str(&name.name);
            span = span.to(name.span);
        }
        if self.eat_as() {
            name = self.ident("a name for the module")?;
        }
        self.end_of_stmt()?;
        if late {
            self.diags.push(Diagnostic::new(
                "E0210",
                keyword,
                "imports go at the top of the file",
                "move this up",
            ));
        }
        Ok(Import { path, span, name })
    }

    /// `test` is a name like any other, except before the name of a test.
    fn is_test(&self) -> bool {
        // There is at least the end of the code after it.
        self.peek() == &Tok::Ident("test".to_string())
            && matches!(self.tokens[self.pos + 1].tok, Tok::Str(_))
    }

    /// `extern` is one too, except before the name of a library.
    fn is_extern(&self) -> bool {
        self.peek() == &Tok::Ident("extern".to_string())
            && matches!(self.tokens[self.pos + 1].tok, Tok::Str(_))
    }

    /// `extern "SDL3" { ... }`: functions and types in C.
    fn external(&mut self, file: &mut File) -> Parse<()> {
        self.advance();
        let span = self.span();
        let name = match self.peek() {
            Tok::Str(parts) => match &parts[..] {
                [StrTok::Text(name)] if is_library(name) => name.clone(),
                _ => {
                    let message = "this is not the name of a library in C";
                    let label = "cannot be one";
                    let help = "write `\"SDL3\"` for the library `libSDL3.so`, or name a C file next to \
                                this one, as in `\"sound.c\"`";
                    return self.fail(Diagnostic::new("E0214", span, message, label).help(help));
                }
            },
            _ => return self.unexpected("the name of a library"),
        };
        self.advance();
        let library = Ident { name, span };
        self.expect(Tok::LBrace)?;
        while self.peek() != &Tok::RBrace {
            let public = self.eat(&Tok::Pub);
            if self.peek() == &Tok::Ident("type".to_string()) {
                self.advance();
                file.structs.push(Struct {
                    public,
                    name: self.ident("a name for the type")?,
                    type_params: Vec::new(),
                    traits: Vec::new(),
                    fields: Vec::new(),
                    funcs: Vec::new(),
                    in_c: true,
                });
            } else if self.peek() == &Tok::Fn {
                file.funcs.push(self.external_func(public, &library)?);
            } else {
                return self.unexpected("a function of C, or `type` and a name");
            }
            self.end_of_field()?;
        }
        self.advance();
        Ok(())
    }

    /// A function in C. It only has a head.
    fn external_func(&mut self, public: bool, library: &Ident) -> Parse<Func> {
        let mut func = self.func_head(public, false)?;
        let span = func.name.span;
        let wrong = |message: &str, label: &str, help: &str| {
            Diagnostic::new("E0214", span, message, label).help(help)
        };
        if !func.type_params.is_empty() {
            return self.fail(wrong(
                "a function in C has no type parameters",
                "each type has to be known",
                "declare what C has, and write a generic function that calls it",
            ));
        }
        if self.peek() == &Tok::LBrace {
            return self.fail(wrong(
                "this function is in C",
                "has a body here",
                "functions in cns-lang go outside of `extern`",
            ));
        }
        func.library = Some(library.clone());
        Ok(func)
    }

    fn test(&mut self) -> Parse<Test> {
        let start = self.pos;
        let keyword = self.advance().span;
        let span = self.span();
        let name = match self.peek() {
            Tok::Str(parts) => match &parts[..] {
                [StrTok::Text(text)] if text.contains(char::is_control) => {
                    let message = "the name of a test is a single line";
                    let label = "this has a break or another character that cannot be seen";
                    return self.fail(Diagnostic::new("E0201", span, message, label));
                }
                [StrTok::Text(text)] if !text.trim().is_empty() => text.clone(),
                [] | [StrTok::Text(_)] => {
                    let message = "a test needs a name";
                    let diag = Diagnostic::new("E0201", span, message, "nothing in here");
                    let help = "say what has to be true, as in `test \"nobody pays twice\"`";
                    return self.fail(diag.help(help));
                }
                _ => {
                    let message = "the name of a test is always the same";
                    let label = "`${...}` cannot be used here";
                    return self.fail(Diagnostic::new("E0201", span, message, label));
                }
            },
            _ => return self.unexpected("the name of the test"),
        };
        self.advance();
        let word = |tok: &Tok, word: &str| matches!(tok, Tok::Ident(name) if name == word);
        let has_faults = word(self.peek(), "with");
        if has_faults {
            self.advance();
            if !word(self.peek(), "faults") {
                return self.unexpected("`faults`");
            }
            self.advance();
        }
        let body = self.block()?;
        let func = Func {
            public: false,
            name: Ident {
                name: format!("test \"{name}\""),
                span: keyword.to(span),
            },
            type_params: Vec::new(),
            receiver: None,
            params: Vec::new(),
            ret: None,
            has_body: true,
            is_derived: false,
            library: None,
            body,
        };
        Ok(Test {
            name,
            has_faults,
            func,
            tokens: start..self.pos,
        })
    }

    fn constant(&mut self, public: bool) -> Parse<Constant> {
        self.advance();
        let name = self.ident("a name for the constant")?;
        let ty = match self.eat(&Tok::Colon) {
            true => Some(self.ty()?),
            false => None,
        };
        self.expect(Tok::Assign)?;
        let value = self.expr()?;
        self.end_of_stmt()?;
        Ok(Constant {
            public,
            name,
            ty,
            value,
        })
    }

    fn structure(&mut self, public: bool) -> Parse<Struct> {
        self.advance();
        let name = self.ident("a struct name")?;
        let type_params = self.type_params()?;
        let traits = self.traits()?;
        self.expect(Tok::LBrace)?;
        let mut fields = Vec::new();
        let mut funcs = Vec::new();
        while self.peek() != &Tok::RBrace {
            if let Some(func) = self.inner_func(true)? {
                funcs.push(func);
                continue;
            }
            let private = self.eat(&Tok::Private);
            let name = self.ident("a field name")?;
            self.expect(Tok::Colon)?;
            let ty = self.ty()?;
            let in_json = self.name_in_json()?;
            fields.push(Field {
                private,
                name,
                ty,
                in_json,
            });
            self.end_of_field()?;
        }
        self.advance();
        Ok(Struct {
            public,
            name,
            type_params,
            traits,
            fields,
            funcs,
            in_c: false,
        })
    }

    fn enumeration(&mut self, public: bool) -> Parse<Enum> {
        self.advance();
        let name = self.ident("an enum name")?;
        let type_params = self.type_params()?;
        let traits = self.traits()?;
        self.expect(Tok::LBrace)?;
        let mut variants = Vec::new();
        let mut funcs = Vec::new();
        while self.peek() != &Tok::RBrace {
            if let Some(func) = self.inner_func(false)? {
                funcs.push(func);
                continue;
            }
            let name = self.ident("a variant name")?;
            let mut payload = Vec::new();
            let mut from = None;
            if self.eat(&Tok::LParen) {
                loop {
                    from = from.or(self.eat_from());
                    payload.push(self.ty()?);
                    if !self.eat(&Tok::Comma) || self.peek() == &Tok::RParen {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
            }
            let in_json = self.name_in_json()?;
            variants.push(Variant {
                name,
                payload,
                from,
                in_json,
            });
            self.end_of_field()?;
        }
        self.advance();
        Ok(Enum {
            public,
            name,
            type_params,
            traits,
            variants,
            funcs,
        })
    }

    fn trait_item(&mut self, public: bool) -> Parse<Trait> {
        self.advance();
        let name = self.ident("a trait name")?;
        let type_params = self.type_params()?;
        let requires = self.traits()?;
        self.expect(Tok::LBrace)?;
        let mut funcs = Vec::new();
        while self.peek() != &Tok::RBrace {
            funcs.push(self.trait_func()?);
        }
        self.advance();
        Ok(Trait {
            public,
            name,
            type_params,
            requires,
            funcs,
        })
    }

    /// A function in a trait. It can do without a body.
    fn trait_func(&mut self) -> Parse<Func> {
        let start = self.span();
        let wrong = |span, message: &str, label: &str, help: &str| {
            Diagnostic::new("E0212", span, message, label).help(help)
        };
        if self.peek() == &Tok::Pub {
            return self.fail(wrong(
                start,
                "functions in a trait are not marked with `pub`",
                "leave this out",
                "they can be used wherever the trait can",
            ));
        }
        if self.peek() != &Tok::Fn {
            return self.unexpected("a function");
        }
        let mut func = self.func_head(false, true)?;
        let name = func.name.span;
        if func.receiver.is_none() {
            return self.fail(wrong(
                name,
                "a function in a trait needs `self`",
                "cannot be called on a value",
                "write `self`, `mut self` or `take self` as the first parameter",
            ));
        }
        if !func.type_params.is_empty() {
            return self.fail(wrong(
                name,
                "a function in a trait cannot have type parameters",
                "has its own",
                "put them after the name of the trait",
            ));
        }
        if self.peek() == &Tok::LBrace {
            func.body = self.block()?;
            func.has_body = true;
        } else {
            self.end_of_field()?;
        }
        Ok(func)
    }

    /// `: Storable + Repository<User>` after the name of a type, if present.
    fn traits(&mut self) -> Parse<Vec<TypeExpr>> {
        let mut traits = Vec::new();
        if self.eat(&Tok::Colon) {
            loop {
                if !matches!(self.peek(), Tok::Ident(_)) {
                    return self.unexpected("a trait");
                }
                traits.push(self.ty()?);
                if !self.eat(&Tok::Plus) {
                    break;
                }
            }
        }
        Ok(traits)
    }

    /// A function in a struct or enum, if there is one here.
    fn inner_func(&mut self, in_struct: bool) -> Parse<Option<Func>> {
        let public = self.peek() == &Tok::Pub;
        let keyword = self.span();
        if self.peek() == &Tok::Private {
            // There is at least the end of the code after it.
            let is_func = self.tokens[self.pos + 1].tok == Tok::Fn;
            let (message, help) = if is_func {
                (
                    "functions are not marked with `private`",
                    "they are private unless marked with `pub`",
                )
            } else if !in_struct {
                (
                    "variants cannot be private",
                    "a `match` has to be able to handle every variant",
                )
            } else {
                return Ok(None);
            };
            let diag = Diagnostic::new("E0201", keyword, message, "leave this out");
            return self.fail(diag.help(help));
        }
        if public {
            self.advance();
        }
        if self.peek() == &Tok::Fn {
            return self.func(public, true).map(Some);
        }
        if public {
            let diag = Diagnostic::new(
                "E0201",
                keyword,
                "only functions are marked with `pub` in here",
                "leave this out",
            );
            return self.fail(diag.help(match in_struct {
                true => {
                    "the fields of a `pub` struct are `pub`, except those marked with `private`"
                }
                false => "the variants of a `pub` enum are always `pub`",
            }));
        }
        Ok(None)
    }

    /// `<T, U: Key + Text>` after the name of what is being defined, if present.
    fn type_params(&mut self) -> Parse<Vec<TypeParam>> {
        let mut params = Vec::new();
        let open = self.pos;
        if !self.eat(&Tok::Lt) {
            return Ok(params);
        }
        loop {
            let name = self.ident("a name for the type")?;
            let constraints = self.traits()?;
            params.push(TypeParam { name, constraints });
            if !self.eat(&Tok::Comma) || self.peek() == &Tok::Gt {
                break;
            }
        }
        self.type_brackets.extend([open, self.pos]);
        self.expect(Tok::Gt)?;
        Ok(params)
    }

    fn ty(&mut self) -> Parse<TypeExpr> {
        if self.peek() == &Tok::Fn {
            return self.nested(Self::func_type);
        }
        self.nested(|p| {
            let mut name = Path {
                module: None,
                class: None,
                name: p.ident("a type")?,
            };
            if p.eat(&Tok::Dot) {
                let inner = p.ident("the name of a type")?;
                name.module = Some(std::mem::replace(&mut name.name, inner));
            }
            if name.module.is_some() && p.eat(&Tok::Dot) {
                let inner = p.ident("the name of a type")?;
                name.class = Some(std::mem::replace(&mut name.name, inner));
            }
            let mut span = name.span();
            let mut args = Vec::new();
            let open = p.pos;
            if p.eat(&Tok::Lt) {
                loop {
                    args.push(match p.size() {
                        Some(size) => size,
                        None => p.ty()?,
                    });
                    if !p.eat(&Tok::Comma) {
                        break;
                    }
                }
                p.type_brackets.extend([open, p.pos]);
                span = span.to(p.expect(Tok::Gt)?);
            }
            Ok(TypeExpr {
                name,
                args,
                func: None,
                number: None,
                span,
            })
        })
    }

    /// The number in `Array<Int, 80>`, if there is one next.
    fn size(&mut self) -> Option<TypeExpr> {
        let Tok::Int(number) = *self.peek() else {
            return None;
        };
        let span = self.advance().span;
        let name = Ident {
            name: number.to_string(),
            span,
        };
        Some(TypeExpr {
            name: Path {
                module: None,
                class: None,
                name,
            },
            args: Vec::new(),
            func: None,
            number: Some(number),
            span,
        })
    }

    /// `fn(User, mut Int) -> Bool`
    fn func_type(&mut self) -> Parse<TypeExpr> {
        let start = self.advance().span;
        self.expect(Tok::LParen)?;
        let (mut modes, mut args) = (Vec::new(), Vec::new());
        while self.peek() != &Tok::RParen {
            if let [name, colon, ..] = &self.tokens[self.pos..]
                && let (Tok::Ident(_), Tok::Colon) = (&name.tok, &colon.tok)
            {
                let message = "the type of a function only has the types of its parameters";
                let span = name.span.to(colon.span);
                let diag = Diagnostic::new("E0201", span, message, "leave this out");
                return self.fail(diag.help("for example `fn(Int, mut User) -> Bool`"));
            }
            modes.push(self.mode());
            args.push(self.ty()?);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        let mut span = start.to(self.expect(Tok::RParen)?);
        if self.eat(&Tok::Arrow) {
            let ret = self.ty()?;
            span = span.to(ret.span);
            args.push(ret);
        }
        let name = Ident {
            name: "fn".to_string(),
            span: start,
        };
        Ok(TypeExpr {
            name: Path {
                module: None,
                class: None,
                name,
            },
            args,
            func: Some(modes),
            number: None,
            span,
        })
    }

    /// `mut` or `take` in front of the type of a parameter, if one is there.
    fn mode(&mut self) -> Mode {
        let mode = self.peek_mode();
        if mode != Mode::Read {
            self.advance();
        }
        mode
    }

    fn peek_mode(&self) -> Mode {
        match self.peek() {
            Tok::Mut => Mode::Mut,
            Tok::Take => Mode::Take,
            _ => Mode::Read,
        }
    }

    /// `from` in front of the type of an error. Without a type after it, it is one itself.
    fn eat_from(&mut self) -> Option<Span> {
        let next = self.tokens.get(self.pos + 1).map(|token| &token.tok);
        let is_from = self.peek() == &Tok::Ident("from".to_string());
        (is_from && matches!(next, Some(Tok::Ident(_)))).then(|| self.advance().span)
    }

    /// `as`, which is a name like any other in all other places.
    fn eat_as(&mut self) -> bool {
        let is_as = self.peek() == &Tok::Ident("as".to_string()) && !self.token().newline;
        if is_as {
            self.advance();
        }
        is_as
    }

    /// `as "name"` behind a field or variant, if it has another name in JSON.
    fn name_in_json(&mut self) -> Parse<Option<Ident>> {
        if !self.eat_as() {
            return Ok(None);
        }
        let span = self.span();
        let Tok::Str(parts) = self.peek() else {
            return self.unexpected("the name in JSON, such as `\"name\"`");
        };
        let name = match &parts[..] {
            [StrTok::Text(text)] => text.clone(),
            _ => {
                let message = "a name in JSON is always the same";
                let label = "`${...}` cannot be used here";
                return self.fail(Diagnostic::new("E0201", span, message, label));
            }
        };
        self.advance();
        Ok(Some(Ident { name, span }))
    }

    /// Fields are separated by commas, line breaks or both.
    fn end_of_field(&mut self) -> Parse<()> {
        if self.eat(&Tok::Comma) || self.token().newline || self.peek() == &Tok::RBrace {
            Ok(())
        } else {
            self.unexpected("`,` or a new line")
        }
    }

    fn func(&mut self, public: bool, inside: bool) -> Parse<Func> {
        let mut func = self.func_head(public, inside)?;
        if self.in_std && !inside && self.peek() != &Tok::LBrace {
            return Ok(func);
        }
        func.body = self.block()?;
        func.has_body = true;
        Ok(func)
    }

    /// Everything up to the body, which is left empty. `inside` tells that this
    /// is in a struct, enum or trait.
    fn func_head(&mut self, public: bool, inside: bool) -> Parse<Func> {
        if self.peek() != &Tok::Fn {
            return self.unexpected(ITEM);
        }
        self.advance();
        let name = self.ident("a function name")?;
        let type_params = self.type_params()?;
        self.expect(Tok::LParen)?;
        let receiver = self.receiver(inside)?;
        let mut params = Vec::new();
        // After `self`, a comma has to come before anything else.
        let more = receiver.is_none() || self.eat(&Tok::Comma);
        while more && self.peek() != &Tok::RParen {
            let name = self.ident("a parameter name")?;
            self.expect(Tok::Colon)?;
            let mode = self.mode();
            let ty = self.ty()?;
            params.push(Param { name, mode, ty });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        let ret = if self.eat(&Tok::Arrow) {
            Some(self.ty()?)
        } else {
            None
        };
        let body = Block {
            stmts: Vec::new(),
            span: self.prev_span(),
        };
        Ok(Func {
            public,
            name,
            type_params,
            receiver,
            params,
            ret,
            has_body: false,
            is_derived: false,
            library: None,
            body,
        })
    }

    /// `self`, `mut self` or `take self` at the start of the parameters.
    fn receiver(&mut self, inside: bool) -> Parse<Option<Receiver>> {
        let mode = self.peek_mode();
        let marked = usize::from(mode != Mode::Read);
        // After `mut` there is at least the end of the code.
        if self.tokens[self.pos + marked].tok != Tok::This {
            return Ok(None);
        }
        self.pos += marked;
        let span = self.advance().span;
        if !inside {
            let diag = Diagnostic::new(
                "E0211",
                span,
                "only functions in a struct or enum can have `self`",
                "not in one",
            );
            return self.fail(diag.help("move the function into the `{ }` of its type"));
        }
        if self.peek() == &Tok::Colon {
            let diag = Diagnostic::new("E0211", span, "`self` has no type", "always this type");
            return self.fail(diag.help("write `self`, `mut self` or `take self`"));
        }
        let name = Ident {
            name: "self".to_string(),
            span,
        };
        Ok(Some(Receiver { mode, name }))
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
                        p.reset(depth);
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
        let mut braces = self.open_braces(start);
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
                    Some(self.ty()?)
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
            Tok::Return | Tok::Break | Tok::Continue => {
                let kind = self.jump()?;
                self.end_of_stmt()?;
                kind
            }
            Tok::If => StmtKind::If(self.choice(false)?),
            Tok::Scope => {
                self.advance();
                // Anywhere else, `limit` is a name like any other.
                let limit = if self.eat(&Tok::Ident("limit".to_string())) {
                    if self.peek() == &Tok::LBrace {
                        return self.unexpected("a number, as in `scope limit 10 {`");
                    }
                    Some(self.header_expr()?)
                } else if self.peek() == &Tok::LBrace {
                    None
                } else {
                    return self.unexpected("`{` or `limit`");
                };
                let body = self.block()?;
                StmtKind::Scope { limit, body }
            }
            Tok::While => {
                self.advance();
                let cond = self.header_expr()?;
                let body = self.block()?;
                StmtKind::While { cond, body }
            }
            Tok::For => {
                self.advance();
                let name = self.ident("a variable name")?;
                let second = if self.eat(&Tok::Comma) {
                    Some(self.ident("a variable name")?)
                } else {
                    None
                };
                self.expect(Tok::In)?;
                let start = self.header_expr()?;
                if second.is_none() && self.eat(&Tok::DotDot) {
                    let end = self.header_expr()?;
                    let body = self.block()?;
                    StmtKind::For {
                        name,
                        start,
                        end,
                        body,
                    }
                } else {
                    let names = std::iter::once(name).chain(second).collect();
                    let body = self.block()?;
                    StmtKind::ForEach {
                        names,
                        items: start,
                        body,
                    }
                }
            }
            _ => {
                let kind = self.assign_or_expr()?;
                self.end_of_stmt()?;
                kind
            }
        };
        let mut span = start.to(self.prev_span());
        // A trailing `;` is not part of the statement.
        if self.pos > 0 && self.tokens[self.pos - 1].tok == Tok::Semi {
            span.end -= 1;
        }
        Ok(Stmt { kind, span })
    }

    fn choice(&mut self, gives_value: bool) -> Parse<If> {
        let depth = self.depth;
        let mut arms = Vec::new();
        let otherwise = loop {
            self.expect(Tok::If)?;
            let cond = self.cond()?;
            // Later stages put what comes after these inside of them.
            let is_around = gives_value || matches!(cond, Cond::Let { .. });
            arms.push((cond, self.block()?));
            if !self.eat(&Tok::Else) {
                break None;
            }
            if self.peek() != &Tok::If {
                break Some(self.block()?);
            }
            if is_around {
                self.deeper()?;
            }
        };
        self.depth = depth;
        Ok(If { arms, otherwise })
    }

    fn cond(&mut self) -> Parse<Cond> {
        if !self.eat(&Tok::Let) {
            return Ok(Cond::Is(self.header_expr()?));
        }
        let pattern = self.pattern()?;
        let wrong = match &pattern {
            Pattern::Value(_) => Some("compare it with `==`, without `let`"),
            Pattern::Variant { name, .. } if name.name == "_" => {
                Some("write the name of a variant, as in `if let Some(value) = ...`")
            }
            Pattern::Variant { .. } => None,
        };
        if let Some(help) = wrong {
            let message = "`if let` looks for a variant of an enum";
            let diag = Diagnostic::new("E0208", pattern.span(), message, "this is none");
            return self.fail(diag.help(help));
        }
        self.expect(Tok::Assign)?;
        let value = self.header_expr()?;
        Ok(Cond::Let { pattern, value })
    }

    /// An `if` where a value is needed.
    fn if_expr(&mut self) -> Parse<Expr> {
        let start = self.span();
        let outer_tallest = std::mem::take(&mut self.tallest);
        let found = self.enclosed(0, |p| p.choice(true))?;
        let height = 1 + self.tallest;
        self.tallest = self.tallest.max(outer_tallest);
        let span = start.to(self.prev_span());
        self.node(ExprKind::If(found), span, height)
    }

    /// `unsafe { ... }`
    fn unsafe_block(&mut self) -> Parse<Expr> {
        let start = self.advance().span;
        let outer_tallest = std::mem::take(&mut self.tallest);
        let block = self.enclosed(0, Self::block)?;
        let height = 1 + self.tallest;
        self.tallest = self.tallest.max(outer_tallest);
        let span = start.to(self.prev_span());
        self.node(ExprKind::Unsafe(block), span, height)
    }

    /// `return`, `break` or `continue`.
    fn jump(&mut self) -> Parse<StmtKind> {
        Ok(match self.advance().tok {
            Tok::Break => StmtKind::Break,
            Tok::Continue => StmtKind::Continue,
            _ if self.at_end_of_stmt() || self.peek() == &Tok::Comma => StmtKind::Return(None),
            _ => StmtKind::Return(Some(self.expr()?)),
        })
    }

    fn assign_or_expr(&mut self) -> Parse<StmtKind> {
        let target = self.expr()?;
        let op = match self.peek() {
            Tok::Assign => None,
            Tok::PlusAssign => Some(BinOp::Add),
            Tok::MinusAssign => Some(BinOp::Sub),
            Tok::StarAssign => Some(BinOp::Mul),
            Tok::SlashAssign => Some(BinOp::Div),
            Tok::PercentAssign => Some(BinOp::Rem),
            Tok::AmpAssign => Some(BinOp::BitAnd),
            Tok::PipeAssign => Some(BinOp::BitOr),
            Tok::CaretAssign => Some(BinOp::BitXor),
            Tok::ShlAssign => Some(BinOp::Shl),
            Tok::Gt if self.touches(&Tok::Ge) => Some(BinOp::Shr),
            _ => return Ok(StmtKind::Expr(target)),
        };
        let mut root = &target;
        while let ExprKind::Field { base, .. } | ExprKind::Index { base, .. } = &root.kind {
            root = base;
        }
        if !matches!(root.kind, ExprKind::Name(_)) {
            let diag = Diagnostic::new(
                "E0204",
                target.span,
                "cannot assign to this",
                "only a variable or a part of one can be assigned to",
            );
            return self.fail(diag);
        }
        self.advance();
        if op == Some(BinOp::Shr) {
            self.advance();
        }
        let value = self.expr()?;
        Ok(StmtKind::Assign { target, op, value })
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

    fn header_expr(&mut self) -> Parse<Expr> {
        let outer = std::mem::replace(&mut self.header, true);
        let expr = self.expr()?;
        self.header = outer;
        Ok(expr)
    }

    /// Parses something enclosed in brackets, where the surroundings do not
    /// matter. `parens` tells whether line breaks are ignored inside.
    fn enclosed<T>(&mut self, parens: u32, parse: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        let outer = (self.parens, self.header);
        (self.parens, self.header) = (parens, false);
        let result = parse(self)?;
        (self.parens, self.header) = outer;
        Ok(result)
    }

    fn expr(&mut self) -> Parse<Expr> {
        self.nested(|p| Ok(p.binary(0)?.0))
    }

    /// Whether the next token is this one, and nothing is between it and the current one.
    fn touches(&self, tok: &Tok) -> bool {
        let next = self.tokens.get(self.pos + 1);
        next.is_some_and(|next| next.tok == *tok && next.span.start == self.span().end)
    }

    /// The operator at this place, how strongly it binds, and how many tokens it has.
    fn operator(&self) -> Option<(BinOp, u8, usize)> {
        if self.peek() == &Tok::Gt {
            if self.touches(&Tok::Gt) {
                return Some((BinOp::Shr, BITS, 2));
            }
            // `>>=`
            if self.touches(&Tok::Ge) {
                return None;
            }
        }
        binary_op(self.peek()).map(|(op, power)| (op, power, 1))
    }

    /// Also gives the last operator in it that is not in parentheses.
    fn binary(&mut self, min_power: u8) -> Parse<(Expr, Option<BinOp>)> {
        let mut left = self.unary()?;
        let mut last = None;
        loop {
            let token = self.token();
            let Some((op, power, tokens)) = self.operator() else {
                return Ok((left, last));
            };
            if token.newline && self.parens == 0 && op == BinOp::Sub {
                return Ok((left, last));
            }
            if power < min_power {
                return Ok((left, last));
            }
            let mut sign = self.advance().span;
            for _ in 1..tokens {
                sign = sign.to(self.advance().span);
            }
            if let Some(last) = last
                && last != op
                && (last.is_bits() || op.is_bits())
            {
                return self.fail(mixed(sign, last, op));
            }
            let (right, inner) = self.binary(power + 1)?;
            if let Some(inner) = inner
                && inner.is_bits()
            {
                return self.fail(mixed(sign, op, inner));
            }
            last = Some(op);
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
                // `first<Int>(items)` looks like two comparisons.
                let types = next.tok == Tok::Gt
                    && matches!(&left.kind, ExprKind::Binary(BinOp::Lt, name, _)
                        if matches!(name.kind, ExprKind::Name(_) | ExprKind::Field { .. }));
                let help = if types {
                    "types are not written here; they follow from the values that are used"
                } else {
                    "write `a < b && b < c`, or add parentheses"
                };
                let diag = Diagnostic::new(
                    "E0205",
                    next.span,
                    "comparisons cannot be chained",
                    "second comparison here",
                )
                .help(help);
                return self.fail(diag);
            }
        }
    }

    fn unary(&mut self) -> Parse<Expr> {
        let start = self.span();
        let op = match self.peek() {
            Tok::Minus => UnOp::Neg,
            Tok::Bang => UnOp::Not,
            Tok::Tilde => UnOp::BitNot,
            Tok::Spawn => {
                self.advance();
                if self.peek() == &Tok::LBrace {
                    let diag = Diagnostic::new(
                        "E0201",
                        self.span(),
                        "expected a call, found `{`",
                        "a task is a call of a function",
                    );
                    return self.fail(
                        diag.help("put this in a function, and write `spawn name(...)` here"),
                    );
                }
                let call = self.postfix()?;
                let (span, height) = (start.to(call.span), 1 + call.height);
                return self.node(ExprKind::Spawn(Box::new(call)), span, height);
            }
            _ => return self.postfix(),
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

    fn postfix(&mut self) -> Parse<Expr> {
        let mut expr = self.primary()?;
        loop {
            if self.peek() == &Tok::Question && !self.token().newline {
                let span = expr.span.to(self.advance().span);
                let height = 1 + expr.height;
                expr = self.node(ExprKind::Try(Box::new(expr)), span, height)?;
                continue;
            }
            if self.peek() == &Tok::LBracket && !self.token().newline {
                self.advance();
                let key = Box::new(self.enclosed(1, Self::expr)?);
                let span = expr.span.to(self.expect(Tok::RBracket)?);
                let height = 1 + expr.height.max(key.height);
                let base = Box::new(expr);
                expr = self.node(ExprKind::Index { base, key }, span, height)?;
                continue;
            }
            if self.peek() == &Tok::LParen && !self.token().newline {
                self.advance();
                let (args, args_height) = self.args()?;
                let span = expr.span.to(self.prev_span());
                let height = args_height.max(1 + expr.height);
                let func = Box::new(expr);
                expr = self.node(ExprKind::CallValue { func, args }, span, height)?;
                continue;
            }
            if !self.eat(&Tok::Dot) {
                return Ok(expr);
            }
            let name = self.ident("a field name")?;
            if let ExprKind::Name(module) = &expr.kind {
                let path = Path {
                    module: Some(Ident {
                        name: module.clone(),
                        span: expr.span,
                    }),
                    class: None,
                    name: name.clone(),
                };
                if self.starts_struct(&path)? {
                    expr = self.struct_value(path)?;
                    continue;
                }
            }
            let base = Box::new(expr);
            let next = self.token();
            expr = if next.tok == Tok::LParen && !next.newline {
                self.advance();
                let (args, args_height) = self.args()?;
                let span = base.span.to(self.prev_span());
                let height = args_height.max(1 + base.height);
                self.node(ExprKind::MethodCall { base, name, args }, span, height)?
            } else {
                let span = base.span.to(name.span);
                let height = 1 + base.height;
                self.node(ExprKind::Field { base, name }, span, height)?
            };
        }
    }

    fn primary(&mut self) -> Parse<Expr> {
        let span = self.span();
        let kind = match self.peek() {
            &Tok::Int(n) => match i64::try_from(n) {
                Ok(n) => ExprKind::Int(n),
                Err(_) => ExprKind::LargeInt(n),
            },
            &Tok::Float(f) => ExprKind::Float(f),
            &Tok::Decimal(d) => ExprKind::Decimal(d),
            Tok::True => ExprKind::Bool(true),
            Tok::False => ExprKind::Bool(false),
            Tok::This => ExprKind::Name("self".to_string()),
            Tok::Str(parts) => return self.string(parts),
            Tok::Sql(parts) => return self.query(parts),
            Tok::Ident(name) if name == UNSAFE => return self.unsafe_block(),
            Tok::Ident(_) => return self.name(),
            Tok::Match => return self.match_expr(),
            Tok::If => return self.if_expr(),
            Tok::LBracket => return self.list_or_map(),
            Tok::LParen => {
                self.advance();
                let mut inner = self.enclosed(1, Self::expr)?;
                let close = self.expect(Tok::RParen)?;
                inner.span = span.to(close);
                return Ok(inner);
            }
            _ => return self.unexpected("an expression"),
        };
        self.advance();
        self.node(kind, span, 1)
    }

    fn list_or_map(&mut self) -> Parse<Expr> {
        let start = self.advance().span;
        if self.eat(&Tok::Colon) {
            let span = start.to(self.expect(Tok::RBracket)?);
            return self.node(ExprKind::Map(Vec::new()), span, 1);
        }
        let mut height = 1;
        let mut items = Vec::new();
        let mut entries = Vec::new();
        self.enclosed(1, |p| {
            while p.peek() != &Tok::RBracket {
                let item = p.expr()?;
                height = height.max(1 + item.height);
                // The first item decides whether this is a list or a map.
                if entries.is_empty() && (!items.is_empty() || p.peek() != &Tok::Colon) {
                    items.push(item);
                } else {
                    p.expect(Tok::Colon)?;
                    let value = p.expr()?;
                    height = height.max(1 + value.height);
                    entries.push((item, value));
                }
                if !p.eat(&Tok::Comma) && p.peek() != &Tok::RBracket {
                    return p.unexpected("`,` or `]`");
                }
            }
            Ok(())
        })?;
        let span = start.to(self.expect(Tok::RBracket)?);
        let kind = if entries.is_empty() {
            ExprKind::List(items)
        } else {
            ExprKind::Map(entries)
        };
        self.node(kind, span, height)
    }

    fn string(&mut self, parts: &'t [StrTok]) -> Parse<Expr> {
        let span = self.advance().span;
        let mut out = Vec::new();
        let mut height = 1;
        for part in parts {
            out.push(match part {
                StrTok::Text(text) => StrPart::Text(text.clone()),
                StrTok::Hole(tokens) => {
                    let expr = self.hole(tokens)?;
                    height = height.max(1 + expr.height);
                    StrPart::Expr(expr)
                }
            });
        }
        self.node(ExprKind::Str(out), span, height)
    }

    /// What is in a `${...}`.
    fn hole(&mut self, tokens: &'t [Token]) -> Parse<Expr> {
        let mut hole = Parser {
            in_std: self.in_std,
            tokens,
            pos: 0,
            depth: self.depth,
            parens: 1,
            header: false,
            tallest: 0,
            // No type can be written in here.
            type_brackets: HashSet::new(),
            diags: self.diags,
        };
        let expr = hole.expr()?;
        match hole.peek() {
            Tok::Eof => Ok(expr),
            _ => hole.unexpected("`}`"),
        }
    }

    /// `sql"a = ${b}"` means `%sql.new(["a = ", ""], [%to_sql(b)])`. There is always one more
    /// text than values.
    fn query(&mut self, parts: &'t [StrTok]) -> Parse<Expr> {
        let span = self.advance().span;
        let code = Code(span);
        let mut texts = vec![String::new()];
        let mut values = Vec::new();
        for part in parts {
            match part {
                StrTok::Text(text) => *texts.last_mut().expect("never empty") += text,
                StrTok::Hole(tokens) => {
                    let value = self.hole(tokens)?;
                    let (span, height) = (value.span, 1 + value.height);
                    let kind = Code(span).call(TO_SQL, vec![value]).kind;
                    values.push(self.node(kind, span, height)?);
                    texts.push(String::new());
                }
            }
        }
        let height = values.iter().map(|value| value.height).max().unwrap_or(0) + 2;
        let texts = texts.iter().map(|text| code.text(text)).collect();
        let args = vec![
            code.expr(ExprKind::List(texts)),
            code.expr(ExprKind::List(values)),
        ];
        self.node(code.call(NEW_SQL, args).kind, span, height)
    }

    /// A name on its own, a call, or a struct value.
    fn name(&mut self) -> Parse<Expr> {
        let name = self.ident("an expression")?;
        let next = self.token();
        if next.tok == Tok::LParen && (!next.newline || self.parens > 0) {
            self.advance();
            return self.call(name);
        }
        let path = Path {
            module: None,
            class: None,
            name,
        };
        if self.starts_struct(&path)? {
            return self.struct_value(path);
        }
        let span = path.name.span;
        self.node(ExprKind::Name(path.name.name), span, 1)
    }

    /// True if the values for the struct `path` come next.
    fn starts_struct(&mut self, path: &Path) -> Parse<bool> {
        let next = self.token();
        if next.tok != Tok::LBrace || next.newline {
            return Ok(false);
        }
        if !self.header {
            return Ok(true);
        }
        // No statement starts with `name:`, so this was not meant as a body.
        if let [_, first, second, ..] = &self.tokens[self.pos..]
            && matches!(first.tok, Tok::Ident(_))
            && second.tok == Tok::Colon
        {
            let diag = Diagnostic::new(
                "E0207",
                path.span(),
                "a struct value needs parentheses here",
                "`{` starts the body of the statement",
            )
            .help(format!("write `({path} {{ ... }})`"));
            return self.fail(diag);
        }
        Ok(false)
    }

    fn call(&mut self, name: Ident) -> Parse<Expr> {
        let (args, height) = self.args()?;
        let span = name.span.to(self.prev_span());
        self.node(ExprKind::Call { name, args }, span, height)
    }

    /// The rest of a call after `(`. Also returns the height of the call.
    fn args(&mut self) -> Parse<(Vec<Arg>, u32)> {
        let mut height = 1;
        let args = self.enclosed(1, |p| {
            let mut args = Vec::new();
            while p.peek() != &Tok::RParen {
                let mutable = p.eat(&Tok::Mut);
                let expr = p.expr()?;
                height = height.max(1 + expr.height);
                args.push(Arg { mutable, expr });
                if !p.eat(&Tok::Comma) {
                    break;
                }
            }
            Ok(args)
        })?;
        self.expect(Tok::RParen)?;
        Ok((args, height))
    }

    fn match_expr(&mut self) -> Parse<Expr> {
        let start = self.advance().span;
        let outer_tallest = std::mem::take(&mut self.tallest);
        let value = Box::new(self.header_expr()?);
        self.expect(Tok::LBrace)?;
        let arms = self.enclosed(0, |p| {
            let mut arms = Vec::new();
            while p.peek() != &Tok::RBrace {
                arms.push(p.arm()?);
                p.end_of_field()?;
            }
            Ok(arms)
        })?;
        let span = start.to(self.expect(Tok::RBrace)?);
        let height = 1 + self.tallest;
        self.tallest = self.tallest.max(outer_tallest);
        self.node(ExprKind::Match { value, arms }, span, height)
    }

    fn arm(&mut self) -> Parse<Arm> {
        let pattern = self.pattern()?;
        self.expect(Tok::FatArrow)?;
        let start = self.span();
        let kind = match self.peek() {
            Tok::LBrace => {
                let body = ArmBody::Block(self.block()?);
                return Ok(Arm { pattern, body });
            }
            Tok::Return | Tok::Break | Tok::Continue => self.jump()?,
            _ => self.assign_or_expr()?,
        };
        let body = match kind {
            StmtKind::Expr(value) => ArmBody::Value(value),
            kind => {
                let span = start.to(self.prev_span());
                let stmts = vec![Stmt { kind, span }];
                ArmBody::Block(Block { stmts, span })
            }
        };
        Ok(Arm { pattern, body })
    }

    fn pattern(&mut self) -> Parse<Pattern> {
        if let Tok::Int(_) | Tok::Minus | Tok::True | Tok::False | Tok::Str(_) = self.peek() {
            let value = self.unary()?;
            let is_fixed = match &value.kind {
                ExprKind::Int(_) | ExprKind::LargeInt(_) | ExprKind::Bool(_) => true,
                ExprKind::Str(parts) => {
                    let mut parts = parts.iter();
                    parts.all(|part| matches!(part, StrPart::Text(_)))
                }
                _ => false,
            };
            if !is_fixed {
                let message = "a pattern is a value that is always the same";
                let label = "this has to be calculated";
                let diag = Diagnostic::new("E0208", value.span, message, label);
                return self.fail(diag.help("use `if` to compare with this"));
            }
            return Ok(Pattern::Value(value));
        }
        let name = self.ident("a variant name, an Int, a String or `_`")?;
        let mut bindings = Vec::new();
        if self.eat(&Tok::Dot) {
            // A constant of another module, or a variant with too much in front of it. That depends on the type.
            let part = self.ident("the name of a constant")?;
            if self.peek() == &Tok::LParen {
                return self.fail(only_the_variant(name.span));
            }
            let first = name.span;
            let base = Box::new(self.node(ExprKind::Name(name.name), first, 1)?);
            let span = first.to(part.span);
            let mut value = self.node(ExprKind::Field { base, name: part }, span, 2)?;
            if self.eat(&Tok::Dot) {
                // A number that a class of Godot has a name for.
                let part = self.ident("the name of a constant")?;
                if self.peek() == &Tok::LParen {
                    return self.fail(only_the_variant(first.to(part.span)));
                }
                let (span, base) = (first.to(part.span), Box::new(value));
                value = self.node(ExprKind::Field { base, name: part }, span, 3)?;
            }
            return Ok(Pattern::Value(value));
        }
        if self.eat(&Tok::LParen) {
            loop {
                let binding = self.ident("a name for the value, or `_`")?;
                if matches!(self.peek(), Tok::LParen | Tok::Dot) {
                    let diag = Diagnostic::new(
                        "E0208",
                        binding.span,
                        "patterns cannot be nested yet",
                        "only a name can be used here",
                    )
                    .help("name the value, then use another `match` on it");
                    return self.fail(diag);
                }
                bindings.push(binding);
                if !self.eat(&Tok::Comma) || self.peek() == &Tok::RParen {
                    break;
                }
            }
            self.expect(Tok::RParen)?;
        }
        Ok(Pattern::Variant { name, bindings })
    }

    fn struct_value(&mut self, name: Path) -> Parse<Expr> {
        self.advance();
        let mut height = 1;
        let fields = self.enclosed(0, |p| {
            let mut fields = Vec::new();
            while p.peek() != &Tok::RBrace {
                let field = p.ident("a field name")?;
                p.expect(Tok::Colon)?;
                let value = p.expr()?;
                height = height.max(1 + value.height);
                fields.push((field, value));
                p.end_of_field()?;
            }
            Ok(fields)
        })?;
        let close = self.expect(Tok::RBrace)?;
        let span = name.span().to(close);
        self.node(ExprKind::Struct { name, fields }, span, height)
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
        self.tallest = self.tallest.max(height);
        Ok(Expr { kind, span, height })
    }
}

const EQUALITY: u8 = 3;
const ORDERING: u8 = 4;
/// They cannot stand next to others without parentheses, so this only has to be the highest.
const BITS: u8 = 7;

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
        Tok::Amp => (BinOp::BitAnd, BITS),
        Tok::Pipe => (BinOp::BitOr, BITS),
        Tok::Caret => (BinOp::BitXor, BITS),
        Tok::Shl => (BinOp::Shl, BITS),
        _ => return None,
    })
}

/// The error for `a & b == c`, where `sign` is one of the operators.
fn mixed(sign: Span, first: BinOp, second: BinOp) -> Diagnostic {
    let (one, two) = (first.symbol(), second.symbol());
    let message = format!("`{one}` and `{two}` next to each other need parentheses");
    let label = "it is easy to be wrong about what is calculated first";
    let left = format!("`(a {one} b) {two} c`");
    let right = format!("`a {one} (b {two} c)`");
    let help = match (first.is_question(), second.is_question()) {
        (_, true) => format!("write {left}"),
        (true, _) => format!("write {right}"),
        _ => format!("write {left} or {right}"),
    };
    Diagnostic::new("E0213", sign, message, label).help(help)
}

/// The error for `Payment.Paid` as a pattern, where `span` is `Payment`.
pub fn only_the_variant(span: Span) -> Diagnostic {
    let message = "a pattern is only the name of the variant";
    Diagnostic::new("E0208", span, message, "leave this out")
}

/// Whether this can be behind `extern`: the name of a library, or the path of a C file.
fn is_library(name: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "_+-.".contains(c);
    match is_c_file(name) {
        // It is in the project, so nothing leads out of it.
        true => {
            let mut parts = name.split('/');
            parts.all(|part| part != ".." && !part.is_empty() && part.chars().all(is_plain))
        }
        false => {
            name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(is_plain)
        }
    }
}

/// Whether what stands behind `extern` is a C file next to the source, and not a library of the system.
pub fn is_c_file(name: &str) -> bool {
    name.ends_with(".c")
}

/// Explains words that cannot be used as names.
fn word_help(word: &str) -> Option<String> {
    if word == "async" || word == "await" {
        return Some(format!(
            "cns-lang has no `{word}`: any function may wait, and only its own task is paused; \
             to run a call next to others, write `spawn` before it"
        ));
    }
    if word == "impl" {
        return Some(
            "cns-lang has no `impl`: methods go inside the type, and its traits after its \
             name, as in `struct User: Storable { ... }`"
                .to_string(),
        );
    }
    if word == UNSAFE {
        return Some(
            "`unsafe` stands before a call to C, as in `unsafe { SDL_Quit() }`, and is no name"
                .to_string(),
        );
    }
    RESERVED
        .contains(&word)
        .then(|| format!("`{word}` is reserved for a feature that is not implemented yet"))
}

fn describe(tok: &Tok) -> String {
    let text = match tok {
        Tok::Ident(name) => return format!("`{name}`"),
        Tok::Int(_) | Tok::Float(_) | Tok::Decimal(_) => "a number",
        Tok::Str(_) => "a string",
        Tok::Sql(_) => "a query",
        Tok::Eof => "the end of the code",
        Tok::Fn => "`fn`",
        Tok::Struct => "`struct`",
        Tok::Enum => "`enum`",
        Tok::Const => "`const`",
        Tok::Match => "`match`",
        Tok::Mut => "`mut`",
        Tok::Take => "`take`",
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
        Tok::Import => "`import`",
        Tok::Pub => "`pub`",
        Tok::Trait => "`trait`",
        Tok::Private => "`private`",
        Tok::Scope => "`scope`",
        Tok::Spawn => "`spawn`",
        Tok::This => "`self`",
        Tok::True => "`true`",
        Tok::False => "`false`",
        Tok::LParen => "`(`",
        Tok::RParen => "`)`",
        Tok::LBrace => "`{`",
        Tok::RBrace => "`}`",
        Tok::LBracket => "`[`",
        Tok::RBracket => "`]`",
        Tok::Comma => "`,`",
        Tok::Colon => "`:`",
        Tok::Semi => "`;`",
        Tok::Arrow => "`->`",
        Tok::FatArrow => "`=>`",
        Tok::Question => "`?`",
        Tok::Dot => "`.`",
        Tok::DotDot => "`..`",
        Tok::Assign => "`=`",
        Tok::PlusAssign => "`+=`",
        Tok::MinusAssign => "`-=`",
        Tok::StarAssign => "`*=`",
        Tok::SlashAssign => "`/=`",
        Tok::PercentAssign => "`%=`",
        Tok::AmpAssign => "`&=`",
        Tok::PipeAssign => "`|=`",
        Tok::CaretAssign => "`^=`",
        Tok::ShlAssign => "`<<=`",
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
        Tok::Amp => "`&`",
        Tok::Pipe => "`|`",
        Tok::Caret => "`^`",
        Tok::Tilde => "`~`",
        Tok::Shl => "`<<`",
    };
    text.to_string()
}
