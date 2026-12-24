//! Writes the functions of types that name `ToJson` or `FromJson` and leave them to
//! the compiler. See `docs/json.md`.

use std::collections::HashMap;

use crate::ast::{
    Arg, Arm, ArmBody, BinOp, Block, Enum, Expr, ExprKind, Field, File, Func, Ident, Mode, Param,
    Path, Pattern, Receiver, Stmt, StmtKind, StrPart, Struct, TypeExpr, TypeParam, Variant,
};
use crate::lexer::{Tok, Token};
use crate::{Diagnostic, Span};

pub const TO_JSON: &str = "to_json";
pub const FROM_JSON: &str = "from_json";
/// Names that start with this are functions in `std/json`. No source can have them.
pub const HIDDEN: char = '%';

/// What types name, with the function that this is about.
const TRAITS: [(&str, &str); 2] = [("ToJson", TO_JSON), ("FromJson", FROM_JSON)];

/// Whether something in this source needs `std/json`.
pub fn needs_json(tokens: &[Token]) -> bool {
    let known = |name: &str| TRAITS.iter().any(|&(a, b)| name == a || name == b);
    tokens
        .iter()
        .any(|token| token.any(&|tok| matches!(tok, Tok::Ident(name) if known(name))))
}

/// Adds the functions that the types in a file leave to the compiler.
pub fn derive(file: &mut File, diags: &mut Vec<Diagnostic>) {
    for decl in &mut file.structs {
        let wanted = wanted(&decl.traits, &decl.funcs);
        let names = decl.fields.iter().map(|f| (&f.name, f.in_json.as_ref()));
        check_names(&decl.name, "fields", names, wanted.is_empty(), diags);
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
    }
    for decl in &mut file.enums {
        let wanted = wanted(&decl.traits, &decl.funcs);
        let names = decl.variants.iter().map(|v| (&v.name, v.in_json.as_ref()));
        check_names(&decl.name, "variants", names, wanted.is_empty(), diags);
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
    }
}

/// The error for a type for which the compiler cannot write what it asks for.
fn impossible(func: &str, kind: &str, asked: Span, span: Span, label: &str) -> Diagnostic {
    let message = format!("the compiler cannot write `{func}` for {kind} like this");
    Diagnostic::new("E0351", span, message, label).note(asked, "asked for here")
}

/// Checks the names in JSON: each belongs to one field or variant, and there is a reason to
/// give them.
fn check_names<'a>(
    decl: &Ident,
    members: &str,
    names: impl Iterator<Item = (&'a Ident, Option<&'a Ident>)>,
    is_unused: bool,
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen: HashMap<&str, (Span, bool)> = HashMap::new();
    for (own, in_json) in names {
        let is_other = in_json.is_some();
        if let Some(name) = in_json.filter(|_| is_unused) {
            let message = "this name in JSON is never used";
            let help = format!(
                "it is for the functions that the compiler writes: `{}` needs `ToJson` or \
                 `FromJson` for that, without a function of its own",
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
    let arm = |variant: &Variant| Arm {
        pattern: Pattern {
            name: variant.name.clone(),
            bindings: Vec::new(),
        },
        body: ArmBody::Value(code.text(name_in_json(variant))),
    };
    let name = code.expr(ExprKind::Match {
        value: Box::new(code.name("self")),
        arms: decl.variants.iter().map(arm).collect(),
    });
    let text = code.method("Json", "String", name);
    let last = decl.variants.last().map(|variant| variant.name.span);
    code.writer(text, whole(&decl.name, last))
}

/// `fn from_json(json: Json) -> Result<Name, String>`, which first makes sure that this is an
/// object and then returns `Ok(Name { name: field(json, "name")?, ... })`.
fn from_json(decl: &Struct, span: Span) -> Func {
    let read = |field: &Field| {
        let at = Code(field.ty.span);
        let name = field.in_json.as_ref().unwrap_or(&field.name);
        let args = vec![at.name(JSON), at.text(&name.name)];
        let found = at.call(&format!("{HIDDEN}field"), args);
        let value = at.expr(ExprKind::Try(Box::new(found)));
        (field.name.clone(), value)
    };
    let code = Code(span);
    let check = code.call(&format!("{HIDDEN}check_object"), vec![code.name(JSON)]);
    let check = code.expr(ExprKind::Try(Box::new(check)));
    let value = code.expr(ExprKind::Struct {
        name: Path {
            module: None,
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
    let block = |stmts| Block { stmts, span };
    let compare = |variant: &Variant| {
        let name = Box::new(code.text(name_in_json(variant)));
        let is_this = code.expr(ExprKind::Binary(BinOp::Eq, Box::new(code.name(TEXT)), name));
        let value = code.field(code.name(&decl.name.name), variant.name.clone());
        let found = code.stmt(StmtKind::Return(Some(code.call("Ok", vec![value]))));
        code.stmt(StmtKind::If {
            arms: vec![(is_this, block(vec![found]))],
            otherwise: None,
        })
    };
    let arm = |name: &str, bindings, stmts| Arm {
        pattern: Pattern {
            name: code.ident(name),
            bindings,
        },
        body: ArmBody::Block(block(stmts)),
    };
    let compared = decl.variants.iter().map(compare).collect();
    let search = code.expr(ExprKind::Match {
        value: Box::new(code.name(JSON)),
        arms: vec![
            arm("String", vec![code.ident(TEXT)], compared),
            arm("_", Vec::new(), Vec::new()),
        ],
    });
    let names = decl.variants.iter().map(|v| code.text(name_in_json(v)));
    let names = code.expr(ExprKind::List(names.collect()));
    let why = code.call(&format!("{HIDDEN}none_of"), vec![names, code.name(JSON)]);
    let body = vec![
        code.stmt(StmtKind::Expr(search)),
        code.stmt(StmtKind::Return(Some(code.call("Err", vec![why])))),
    ];
    let last = decl.variants.last().map(|variant| variant.name.span);
    let whole = whole(&decl.name, last);
    code.reader(&decl.name, &decl.type_params, body, whole)
}

fn name_in_json(variant: &Variant) -> &str {
    &variant.in_json.as_ref().unwrap_or(&variant.name).name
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
struct Code(Span);

impl Code {
    fn ident(&self, name: &str) -> Ident {
        Ident {
            name: name.to_string(),
            span: self.0,
        }
    }

    fn expr(&self, kind: ExprKind) -> Expr {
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

    fn text(&self, text: &str) -> Expr {
        self.expr(ExprKind::Str(vec![StrPart::Text(text.to_string())]))
    }

    fn field(&self, base: Expr, name: Ident) -> Expr {
        let base = Box::new(base);
        self.expr(ExprKind::Field { base, name })
    }

    fn call(&self, name: &str, args: Vec<Expr>) -> Expr {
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
                name: self.ident(name),
            },
            args,
            span: self.0,
        }
    }

    /// The function `to_json` that returns `value`.
    fn writer(&self, value: Expr, whole: Span) -> Func {
        let receiver = Receiver {
            mode: Mode::Read,
            name: self.ident("self"),
        };
        let body = vec![self.stmt(StmtKind::Return(Some(value)))];
        Func {
            receiver: Some(receiver),
            ..self.func(
                TO_JSON,
                Vec::new(),
                self.ty("Json", Vec::new()),
                body,
                whole,
            )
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
        let args = type_params.iter();
        let args = args.map(|param| self.ty(&param.name.name, Vec::new()));
        let this = self.ty(&name.name, args.collect());
        let ret = self.ty("Result", vec![this, self.ty("String", Vec::new())]);
        let param = Param {
            name: self.ident(JSON),
            mode: Mode::Read,
            ty: self.ty("Json", Vec::new()),
        };
        self.func(FROM_JSON, vec![param], ret, body, whole)
    }

    /// `whole` is all that the function is about, as it is as much work as that is long.
    fn func(
        &self,
        name: &str,
        params: Vec<Param>,
        ret: TypeExpr,
        stmts: Vec<Stmt>,
        whole: Span,
    ) -> Func {
        Func {
            public: true,
            name: self.ident(name),
            type_params: Vec::new(),
            receiver: None,
            params,
            ret: Some(ret),
            has_body: true,
            is_derived: true,
            body: Block { stmts, span: whole },
        }
    }
}
