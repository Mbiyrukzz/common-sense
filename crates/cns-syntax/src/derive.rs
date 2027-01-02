//! Writes the functions of types that name `ToJson`, `FromJson` or `sql.Row` and leave them to
//! the compiler. See `docs/json.md` and `docs/databases.md`.

use std::collections::HashMap;

use crate::ast::{
    Arg, Arm, ArmBody, BinOp, Block, Cond, Enum, Expr, ExprKind, Field, File, Func, Ident, If,
    Mode, Param, Path, Pattern, Receiver, Stmt, StmtKind, StrPart, Struct, TypeExpr, TypeParam,
    Variant,
};
use crate::lexer::{Tok, Token};
use crate::modules::STD_SQL;
use crate::{Diagnostic, Span};

pub const TO_JSON: &str = "to_json";
pub const FROM_JSON: &str = "from_json";
/// Makes a value a part of a query. Nobody can call this or the next two by name.
pub const TO_SQL: &str = "%to_sql";
/// Gives a List with all rows of an answer.
pub const ROWS: &str = "%rows";
pub const FROM_CELL: &str = "%from_cell";
/// Puts a query together from its texts and values.
pub const NEW_SQL: &str = "%sql.new";
/// The type of a query.
pub const SQL: &str = "Sql";
/// Calls a `main` that has a result, and says how the program ends.
pub const START: &str = "%main";
/// Has the functions for that.
pub const PROGRAM: &str = "%Program";
/// Names that start with this are only for code that the compiler writes. `%json.field` is
/// `field` in `std/json`, even if that is private.
pub const HIDDEN: char = '%';

/// What types name, with the function that this is about.
const TRAITS: [(&str, &str); 2] = [("ToJson", TO_JSON), ("FromJson", FROM_JSON)];
/// The same in `std/sql`.
const ROW: &str = "Row";

/// Whether something in this source needs `std/json`.
pub fn needs_json(tokens: &[Token]) -> bool {
    let known = |name: &str| TRAITS.iter().any(|&(a, b)| name == a || name == b);
    let needs = |tok: &Tok| matches!(tok, Tok::Ident(name) if known(name));
    tokens.iter().any(|token| token.any(&needs))
}

/// The same for `std/lists`. Other types can have methods with these names too.
pub fn needs_lists(tokens: &[Token]) -> bool {
    let known = ["Sortable", "contains", "slice", "add"];
    let needs = |tok: &Tok| matches!(tok, Tok::Ident(name) if known.contains(&name.as_str()));
    tokens.iter().any(|token| token.any(&needs))
}

/// The types in `std/vectors`, and how many Floats each of them has. A program can have a type of its own with the same name.
pub const VECTORS: [(&str, usize); 3] = [("Vector2", 2), ("Vector3", 3), ("Vector4", 4)];

/// The same for `std/vectors`.
pub fn needs_vectors(tokens: &[Token]) -> bool {
    let known = |name: &str| VECTORS.iter().any(|(vector, _)| *vector == name);
    let needs = |tok: &Tok| matches!(tok, Tok::Ident(name) if known(name));
    tokens.iter().any(|token| token.any(&needs))
}

/// The same for `std/sql`, if nothing imports that.
pub fn needs_sql(tokens: &[Token]) -> bool {
    let needs = |tok: &Tok| match tok {
        Tok::Sql(_) => true,
        Tok::Ident(name) => name == SQL,
        _ => false,
    };
    tokens.iter().any(|token| token.any(&needs))
}

/// Adds the functions that the types in a file leave to the compiler.
pub fn derive(file: &mut File, diags: &mut Vec<Diagnostic>) {
    let imports = file.imports.iter();
    let imports = imports.filter(|import| import.path == STD_SQL);
    let modules: Vec<String> = imports.map(|import| import.name.name.clone()).collect();
    // Where a type says that it is a row.
    let row = |traits: &[TypeExpr]| {
        let mut all = traits.iter();
        let row = all.find(|ty| match &ty.name.module {
            Some(module) => modules.contains(&module.name) && ty.name.name.name == ROW,
            None => false,
        });
        row.filter(|ty| ty.args.is_empty()).map(|ty| ty.span)
    };
    for decl in &mut file.structs {
        let wanted = wanted(&decl.traits, &decl.funcs);
        let names = decl.fields.iter().map(|f| (&f.name, f.in_json.as_ref()));
        let unused = wanted.is_empty().then_some(match row(&decl.traits) {
            Some(_) => "; for a column, the query can do that, as in `select total as sum`",
            None => "",
        });
        check_names(&decl.name, "fields", names, unused, diags);
        let private = decl.fields.iter().find(|field| field.private);
        for (func, span) in wanted {
            if let Some(field) = private {
                let help = match func {
                    TO_JSON => "it would show this field to others",
                    _ => "it would let others choose this field",
                };
                let ty = applied(&decl.name, &decl.type_params);
                diags.push(
                    impossible(func, "a struct", span, field.name.span, "is private")
                        .help(format!("{help}; write `{}` yourself", written(func, &ty))),
                );
                continue;
            }
            decl.funcs.push(match func {
                TO_JSON => to_json(decl, span),
                _ => from_json(decl, span),
            });
        }
        match (row(&decl.traits), private) {
            (Some(asked), Some(field)) => diags.push(
                Diagnostic::new(
                    "E0351",
                    field.name.span,
                    "a struct like this cannot be a row",
                    "is private",
                )
                .note(asked, "asked for here")
                .help("the database could have anything in it; use another struct for the rows"),
            ),
            (Some(asked), None) => {
                let func = rows(decl, asked);
                decl.funcs.push(func);
            }
            (None, _) => {}
        }
    }
    for decl in &mut file.enums {
        let wanted = wanted(&decl.traits, &decl.funcs);
        let row = row(&decl.traits);
        let names = decl.variants.iter().map(|v| (&v.name, v.in_json.as_ref()));
        let is_unused = wanted.is_empty() && row.is_none();
        let unused = is_unused.then_some(", or `sql.Row`");
        check_names(&decl.name, "variants", names, unused, diags);
        let with_values = decl.variants.iter().find(|v| !v.payload.is_empty());
        for (func, span) in wanted {
            if let Some(variant) = with_values {
                let ty = applied(&decl.name, &decl.type_params);
                diags.push(
                    impossible(
                        func,
                        "an enum",
                        span,
                        variant.name.span,
                        "comes with a value",
                    )
                    .help(format!(
                        "there is no usual form for this in JSON; write `{}` yourself",
                        written(func, &ty)
                    )),
                );
                continue;
            }
            decl.funcs.push(match func {
                TO_JSON => enum_to_json(decl, span),
                _ => enum_from_json(decl, span),
            });
        }
        match (row, with_values) {
            (Some(asked), Some(variant)) => diags.push(
                Diagnostic::new(
                    "E0351",
                    variant.name.span,
                    "an enum like this cannot be in a column",
                    "comes with a value",
                )
                .note(asked, "asked for here")
                .help("use another column for the value, or a Json for both"),
            ),
            (Some(asked), None) => {
                let funcs = [enum_to_sql(decl, asked), enum_from_cell(decl, asked)];
                decl.funcs.extend(funcs);
            }
            (None, _) => {}
        }
    }
}

/// Adds the function that the program starts with, if its `main` has a result:
/// ```text
/// fn %main() {
///     match main() {
///         Ok(code) => { %Program.exit(code) }
///         Err(error) => { %Program.fail("${error}") }
///     }
/// }
/// ```
pub fn start(file: &mut File) {
    const VALUE: &str = "%value";
    let main = file.funcs.iter().find(|func| func.name.name == "main");
    let Some((main, ret)) = main.and_then(|main| Some((main, main.ret.as_ref()?))) else {
        return;
    };
    // Otherwise it is no function to start with, which is reported later.
    if !main.params.is_empty() || !main.type_params.is_empty() {
        return;
    }
    // What is wrong with the error is reported at its type.
    let code = Code(ret.args.last().map_or(ret.span, |error| error.span));
    let arm = |name: &str, func: &str, value: Expr| {
        let call = code.stmt(StmtKind::Expr(code.method(PROGRAM, func, value)));
        Arm {
            pattern: Pattern::Variant {
                name: code.ident(name),
                bindings: vec![code.ident(VALUE)],
            },
            body: ArmBody::Block(Block {
                stmts: vec![call],
                span: code.0,
            }),
        }
    };
    let text = code.expr(ExprKind::Str(vec![StrPart::Expr(code.name(VALUE))]));
    let result = code.expr(ExprKind::Match {
        value: Box::new(code.call("main", Vec::new())),
        arms: vec![
            arm("Ok", "exit", code.name(VALUE)),
            arm("Err", "fail", text),
        ],
    });
    let body = vec![code.stmt(StmtKind::Expr(result))];
    let start = code.func(START, Vec::new(), None, body, main.name.span);
    file.funcs.push(start);
}

/// The error for a type for which the compiler cannot write what it asks for.
fn impossible(func: &str, kind: &str, asked: Span, span: Span, label: &str) -> Diagnostic {
    let message = format!("the compiler cannot write `{func}` for {kind} like this");
    Diagnostic::new("E0351", span, message, label).note(asked, "asked for here")
}

/// Checks the names in JSON: each belongs to one field or variant, and there is a reason to
/// give them. If there is none, `unused` is what else to say about that.
fn check_names<'a>(
    decl: &Ident,
    members: &str,
    names: impl Iterator<Item = (&'a Ident, Option<&'a Ident>)>,
    unused: Option<&str>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen: HashMap<&str, (Span, bool)> = HashMap::new();
    for (own, in_json) in names {
        let is_other = in_json.is_some();
        if let (Some(name), Some(more)) = (in_json, unused) {
            let message = "this name in JSON is never used";
            let help = format!(
                "it is for the functions that the compiler writes: `{}` needs `ToJson` or \
                 `FromJson` for that, without a function of its own{more}",
                decl.name
            );
            diags.push(Diagnostic::new("E0354", name.span, message, "has no effect").help(help));
            return;
        }
        let name = in_json.unwrap_or(own);
        let first = seen.insert(&name.name, (name.span, is_other));
        // If both have the same name in the source as well, that is reported later.
        if let Some((first, _)) = first.filter(|(_, was_other)| is_other || *was_other) {
            let message = format!("two {members} have the same name in JSON");
            diags.push(
                Diagnostic::new("E0353", name.span, message, "second one").note(first, "first one"),
            );
        }
    }
}

/// The functions that a type asks for and does not have, and where it does so.
fn wanted(traits: &[TypeExpr], funcs: &[Func]) -> Vec<(&'static str, Span)> {
    let mut all: Vec<(&str, Span)> = Vec::new();
    for ty in traits {
        let known = TRAITS.iter().find(|(name, _)| *name == ty.name.name.name);
        let known = known.filter(|_| ty.name.module.is_none() && ty.args.is_empty());
        let Some(&(_, func)) = known else { continue };
        let has = funcs.iter().any(|own| own.name.name == func);
        if !has && all.iter().all(|&(other, _)| other != func) {
            all.push((func, ty.span));
        }
    }
    all
}

/// How a type has to declare one of these functions.
fn written(func: &str, ty: &str) -> String {
    match func {
        TO_JSON => "fn to_json(self) -> Json".to_string(),
        _ => format!("fn from_json(json: Json) -> Result<{ty}, String>"),
    }
}

/// A type with its own parameters, such as `Pair<A, B>`.
fn applied(name: &Ident, params: &[TypeParam]) -> String {
    let params: Vec<&str> = params.iter().map(|p| p.name.name.as_str()).collect();
    match params.is_empty() {
        true => name.name.clone(),
        false => format!("{}<{}>", name.name, params.join(", ")),
    }
}

/// `fn to_json(self) -> Json { return Json.Object(["name": to_json(self.name), ...]) }`
fn to_json(decl: &Struct, span: Span) -> Func {
    let entries = decl.fields.iter().map(|field| {
        // What is wrong with a field is reported at its type.
        let at = Code(field.ty.span);
        let value = at.field(at.name("self"), field.name.clone());
        let name = field.in_json.as_ref().unwrap_or(&field.name);
        (at.text(&name.name), at.call(TO_JSON, vec![value]))
    });
    let code = Code(span);
    let fields = code.expr(ExprKind::Map(entries.collect()));
    let object = code.method("Json", "Object", fields);
    let last = decl.fields.last().map(|field| field.ty.span);
    code.writer(object, whole(&decl.name, last))
}

/// `fn to_json(self) -> Json { return Json.String(match self { Open => "open", ... }) }`
fn enum_to_json(decl: &Enum, span: Span) -> Func {
    let code = Code(span);
    let text = code.method("Json", "String", name_of_self(decl, &code));
    code.writer(text, whole_enum(decl))
}

/// `match self { Open => "open", ... }`
fn name_of_self(decl: &Enum, code: &Code) -> Expr {
    let arm = |variant: &Variant| Arm {
        pattern: Pattern::Variant {
            name: variant.name.clone(),
            bindings: Vec::new(),
        },
        body: ArmBody::Value(code.text(name_in_json(variant))),
    };
    code.expr(ExprKind::Match {
        value: Box::new(code.name("self")),
        arms: decl.variants.iter().map(arm).collect(),
    })
}

/// `if text == "open" { return Ok(Name.Open) } ...`, for each variant.
fn compare_names(decl: &Enum, text: &str, code: &Code) -> Vec<Stmt> {
    let compare = |variant: &Variant| {
        let name = Box::new(code.text(name_in_json(variant)));
        let is_this = code.expr(ExprKind::Binary(BinOp::Eq, Box::new(code.name(text)), name));
        let value = code.field(code.name(&decl.name.name), variant.name.clone());
        let found = code.stmt(StmtKind::Return(Some(code.call("Ok", vec![value]))));
        let body = Block {
            stmts: vec![found],
            span: code.0,
        };
        code.stmt(StmtKind::If(If {
            arms: vec![(Cond::Is(is_this), body)],
            otherwise: None,
        }))
    };
    decl.variants.iter().map(compare).collect()
}

/// `["open", ...]`
fn all_names(decl: &Enum, code: &Code) -> Expr {
    let names = decl.variants.iter().map(|v| code.text(name_in_json(v)));
    code.expr(ExprKind::List(names.collect()))
}

/// `fn %to_sql(self) -> Sql { return %sql.string_to(match self { Open => "open", ... }) }`
fn enum_to_sql(decl: &Enum, span: Span) -> Func {
    let code = Code(span);
    let value = code.call("%sql.string_to", vec![name_of_self(decl, &code)]);
    let ret = code.ty(SQL, Vec::new());
    code.of_self(TO_SQL, ret, value, whole_enum(decl))
}

/// `fn %from_cell(cell: Cell) -> Result<Name, String>`, with the same names.
fn enum_from_cell(decl: &Enum, span: Span) -> Func {
    const CELL: &str = "%cell";
    const TEXT: &str = "%text";
    let code = Code(span);
    let text = code.call("%sql.string_from", vec![code.name(CELL)]);
    let mut body = vec![code.stmt(StmtKind::Let {
        name: code.ident(TEXT),
        ty: None,
        mutable: false,
        init: code.expr(ExprKind::Try(Box::new(text))),
    })];
    body.extend(compare_names(decl, TEXT, &code));
    let why = code.call("%sql.none_of", vec![all_names(decl, &code)]);
    body.push(code.stmt(StmtKind::Return(Some(code.call("Err", vec![why])))));
    let param = (CELL, code.ty("%sql.Cell", Vec::new()));
    let ret = code.tried(code.this(&decl.name, &decl.type_params));
    code.func(FROM_CELL, vec![param], ret, body, whole_enum(decl))
}

/// Reads all rows of an answer, after finding the column of each field:
/// ```text
/// fn %rows(answer: Answer) -> Result<List<Name>, String> {
///     let at = find(answer, ["name", ...])?
///     var all: List<Name> = []
///     for row in 0..count(answer) {
///         all.push(Name { name: column(answer, at, row, 0)?, ... })
///     }
///     return Ok(all)
/// }
/// ```
fn rows(decl: &Struct, span: Span) -> Func {
    const ANSWER: &str = "%answer";
    const AT: &str = "%at";
    const ALL: &str = "%all";
    const ROW: &str = "%row";
    let code = Code(span);
    let names = decl.fields.iter().map(|field| code.text(&field.name.name));
    let names = code.expr(ExprKind::List(names.collect()));
    let found = code.call("%sql.find", vec![code.name(ANSWER), names]);
    let list = || code.ty("List", vec![code.this(&decl.name, &decl.type_params)]);
    let read = |(i, field): (usize, &Field)| {
        // What is wrong with a field is reported at its type.
        let at = Code(field.ty.span);
        let mut args = Vec::from([ANSWER, AT, ROW].map(|name| at.name(name)));
        args.push(at.expr(ExprKind::Int(i as i64)));
        let value = at.call("%sql.column", args);
        (field.name.clone(), at.expr(ExprKind::Try(Box::new(value))))
    };
    let value = code.expr(ExprKind::Struct {
        name: Path {
            module: None,
            class: None,
            name: code.ident(&decl.name.name),
        },
        fields: decl.fields.iter().enumerate().map(read).collect(),
    });
    let push = code.stmt(StmtKind::Expr(code.method(ALL, "push", value)));
    let body = vec![
        code.stmt(StmtKind::Let {
            name: code.ident(AT),
            ty: None,
            mutable: false,
            init: code.expr(ExprKind::Try(Box::new(found))),
        }),
        code.stmt(StmtKind::Let {
            name: code.ident(ALL),
            ty: Some(list()),
            mutable: true,
            init: code.expr(ExprKind::List(Vec::new())),
        }),
        code.stmt(StmtKind::For {
            name: code.ident(ROW),
            start: code.expr(ExprKind::Int(0)),
            end: code.call("%sql.count", vec![code.name(ANSWER)]),
            body: Block {
                stmts: vec![push],
                span,
            },
        }),
        code.stmt(StmtKind::Return(Some(
            code.call("Ok", vec![code.name(ALL)]),
        ))),
    ];
    let last = decl.fields.last().map(|field| field.ty.span);
    let param = (ANSWER, code.ty("%sql.Answer", Vec::new()));
    let ret = code.tried(list());
    code.func(ROWS, vec![param], ret, body, whole(&decl.name, last))
}

/// `fn from_json(json: Json) -> Result<Name, String>`, which first makes sure that this is an
/// object and then returns `Ok(Name { name: field(json, "name")?, ... })`.
fn from_json(decl: &Struct, span: Span) -> Func {
    let read = |field: &Field| {
        let at = Code(field.ty.span);
        let name = field.in_json.as_ref().unwrap_or(&field.name);
        let args = vec![at.name(JSON), at.text(&name.name)];
        let found = at.call("%json.field", args);
        let value = at.expr(ExprKind::Try(Box::new(found)));
        (field.name.clone(), value)
    };
    let code = Code(span);
    let check = code.call("%json.check_object", vec![code.name(JSON)]);
    let check = code.expr(ExprKind::Try(Box::new(check)));
    let value = code.expr(ExprKind::Struct {
        name: Path {
            module: None,
            class: None,
            name: code.ident(&decl.name.name),
        },
        fields: decl.fields.iter().map(read).collect(),
    });
    let body = vec![
        code.stmt(StmtKind::Expr(check)),
        code.stmt(StmtKind::Return(Some(code.call("Ok", vec![value])))),
    ];
    let last = decl.fields.last().map(|field| field.ty.span);
    let whole = whole(&decl.name, last);
    code.reader(&decl.name, &decl.type_params, body, whole)
}

/// `fn from_json(json: Json) -> Result<Name, String>`, which compares a text with each name:
/// `match json { String(text) => { if text == "open" { return Ok(Name.Open) } ... }, _ => {} }`.
/// If there is none like it, this returns `Err(none_of(["open", ...], json))`.
fn enum_from_json(decl: &Enum, span: Span) -> Func {
    const TEXT: &str = "%text";
    let code = Code(span);
    let arm = |name: &str, bindings, stmts| Arm {
        pattern: Pattern::Variant {
            name: code.ident(name),
            bindings,
        },
        body: ArmBody::Block(Block { stmts, span }),
    };
    let compared = compare_names(decl, TEXT, &code);
    let search = code.expr(ExprKind::Match {
        value: Box::new(code.name(JSON)),
        arms: vec![
            arm("String", vec![code.ident(TEXT)], compared),
            arm("_", Vec::new(), Vec::new()),
        ],
    });
    let names = all_names(decl, &code);
    let why = code.call("%json.none_of", vec![names, code.name(JSON)]);
    let body = vec![
        code.stmt(StmtKind::Expr(search)),
        code.stmt(StmtKind::Return(Some(code.call("Err", vec![why])))),
    ];
    code.reader(&decl.name, &decl.type_params, body, whole_enum(decl))
}

fn name_in_json(variant: &Variant) -> &str {
    &variant.in_json.as_ref().unwrap_or(&variant.name).name
}

fn whole_enum(decl: &Enum) -> Span {
    let last = decl.variants.last().map(|variant| variant.name.span);
    whole(&decl.name, last)
}

/// From the name of a type to its last field or variant.
fn whole(name: &Ident, last: Option<Span>) -> Span {
    last.map_or(name.span, |last| name.span.to(last))
}

fn arg(expr: Expr) -> Arg {
    let mutable = false;
    Arg { mutable, expr }
}

/// The parameter of `from_json`. An enum can have the name `json`, but not this one.
const JSON: &str = "%json";

/// Makes code that belongs to one place in the source.
pub struct Code(pub Span);

impl Code {
    fn ident(&self, name: &str) -> Ident {
        Ident {
            name: name.to_string(),
            span: self.0,
        }
    }

    pub fn expr(&self, kind: ExprKind) -> Expr {
        Expr {
            kind,
            span: self.0,
            // No more than a few levels, so there is nothing to protect.
            height: 1,
        }
    }

    fn name(&self, name: &str) -> Expr {
        self.expr(ExprKind::Name(name.to_string()))
    }

    pub fn text(&self, text: &str) -> Expr {
        self.expr(ExprKind::Str(vec![StrPart::Text(text.to_string())]))
    }

    fn field(&self, base: Expr, name: Ident) -> Expr {
        let base = Box::new(base);
        self.expr(ExprKind::Field { base, name })
    }

    pub fn call(&self, name: &str, args: Vec<Expr>) -> Expr {
        self.expr(ExprKind::Call {
            name: self.ident(name),
            args: args.into_iter().map(arg).collect(),
        })
    }

    /// `base.name(value)`
    fn method(&self, base: &str, name: &str, value: Expr) -> Expr {
        self.expr(ExprKind::MethodCall {
            base: Box::new(self.name(base)),
            name: self.ident(name),
            args: vec![arg(value)],
        })
    }

    fn stmt(&self, kind: StmtKind) -> Stmt {
        Stmt { kind, span: self.0 }
    }

    fn ty(&self, name: &str, args: Vec<TypeExpr>) -> TypeExpr {
        TypeExpr {
            name: Path {
                module: None,
                class: None,
                name: self.ident(name),
            },
            args,
            func: None,
            number: None,
            span: self.0,
        }
    }

    /// `Result<ty, String>`
    fn tried(&self, ty: TypeExpr) -> TypeExpr {
        self.ty("Result", vec![ty, self.ty("String", Vec::new())])
    }

    /// A declared type with its own parameters.
    fn this(&self, name: &Ident, type_params: &[TypeParam]) -> TypeExpr {
        let args = type_params.iter();
        let args = args.map(|param| self.ty(&param.name.name, Vec::new()));
        self.ty(&name.name, args.collect())
    }

    /// The function `to_json` that returns `value`.
    fn writer(&self, value: Expr, whole: Span) -> Func {
        self.of_self(TO_JSON, self.ty("Json", Vec::new()), value, whole)
    }

    /// A method without parameters that returns `value`.
    fn of_self(&self, name: &str, ret: TypeExpr, value: Expr, whole: Span) -> Func {
        let receiver = Receiver {
            mode: Mode::Read,
            name: self.ident("self"),
        };
        let body = vec![self.stmt(StmtKind::Return(Some(value)))];
        Func {
            receiver: Some(receiver),
            ..self.func(name, Vec::new(), ret, body, whole)
        }
    }

    /// The function `from_json` for the type with this name and these parameters.
    fn reader(
        &self,
        name: &Ident,
        type_params: &[TypeParam],
        body: Vec<Stmt>,
        whole: Span,
    ) -> Func {
        let ret = self.tried(self.this(name, type_params));
        let param = (JSON, self.ty("Json", Vec::new()));
        self.func(FROM_JSON, vec![param], ret, body, whole)
    }

    /// `whole` is all that the function is about, as it is as much work as that is long.
    fn func(
        &self,
        name: &str,
        params: Vec<(&str, TypeExpr)>,
        ret: impl Into<Option<TypeExpr>>,
        stmts: Vec<Stmt>,
        whole: Span,
    ) -> Func {
        let params = params.into_iter().map(|(name, ty)| Param {
            name: self.ident(name),
            mode: Mode::Read,
            ty,
        });
        Func {
            public: true,
            name: self.ident(name),
            type_params: Vec::new(),
            receiver: None,
            params: params.collect(),
            ret: ret.into(),
            has_body: true,
            is_derived: true,
            library: None,
            body: Block { stmts, span: whole },
        }
    }
}
