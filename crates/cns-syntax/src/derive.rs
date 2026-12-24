//! Writes the functions of types that name `ToJson` or `FromJson` and leave them to
//! the compiler. See `docs/json.md`.

use crate::ast::{
    Arg, Block, Enum, Expr, ExprKind, Field, File, Func, Ident, Mode, Param, Path, Receiver, Stmt,
    StmtKind, StrPart, Struct, TypeExpr, TypeParam,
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
        .any(|token| matches!(&token.tok, Tok::Ident(name) if known(name)))
}

/// Adds the functions that the types in a file leave to the compiler.
pub fn derive(file: &mut File, diags: &mut Vec<Diagnostic>) {
    for decl in &mut file.structs {
        for (func, span) in wanted(&decl.traits, &decl.funcs) {
            if let Some(field) = decl.fields.iter().find(|field| field.private) {
                let message = format!("the compiler cannot write `{func}` for a struct like this");
                let label = "is private";
                let help = match func {
                    TO_JSON => "it would show this field to others",
                    _ => "it would let others choose this field",
                };
                diags.push(
                    Diagnostic::new("E0351", field.name.span, message, label)
                        .note(span, "asked for here")
                        .help(format!("{help}; write `{}` yourself", head(func, decl))),
                );
                continue;
            }
            decl.funcs.push(match func {
                TO_JSON => to_json(decl, span),
                _ => from_json(decl, span),
            });
        }
    }
    for decl in &file.enums {
        for (func, span) in wanted(&decl.traits, &decl.funcs) {
            let message = format!("the compiler cannot write `{func}` for an enum yet");
            let Enum {
                name, type_params, ..
            } = decl;
            let ty = applied(name, type_params);
            diags.push(
                Diagnostic::new("E0351", span, message, "asked for here").help(format!(
                    "write `{}` in `{}`",
                    written(func, &ty),
                    name.name
                )),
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

fn head(func: &str, decl: &Struct) -> String {
    written(func, &applied(&decl.name, &decl.type_params))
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
        let value = at.expr(ExprKind::Field {
            base: Box::new(at.name("self")),
            name: field.name.clone(),
        });
        (at.text(&field.name.name), at.call(TO_JSON, vec![value]))
    });
    let code = Code(span);
    let fields = code.expr(ExprKind::Map(entries.collect()));
    let object = code.expr(ExprKind::MethodCall {
        base: Box::new(code.name("Json")),
        name: code.ident("Object"),
        args: vec![arg(fields)],
    });
    let receiver = Receiver {
        mode: Mode::Read,
        name: code.ident("self"),
    };
    Func {
        receiver: Some(receiver),
        ..code.func(
            TO_JSON,
            Vec::new(),
            code.ty("Json", Vec::new()),
            vec![code.stmt(StmtKind::Return(Some(object)))],
            decl,
        )
    }
}

/// `fn from_json(json: Json) -> Result<Name, String>`, which first makes sure that this is an
/// object and then returns `Ok(Name { name: field(json, "name")?, ... })`.
fn from_json(decl: &Struct, span: Span) -> Func {
    let read = |Field { name, ty, .. }: &Field| {
        let at = Code(ty.span);
        let args = vec![at.name("json"), at.text(&name.name)];
        let found = at.call(&format!("{HIDDEN}field"), args);
        (name.clone(), at.expr(ExprKind::Try(Box::new(found))))
    };
    let code = Code(span);
    let check = code.call(&format!("{HIDDEN}check_object"), vec![code.name("json")]);
    let check = code.expr(ExprKind::Try(Box::new(check)));
    let value = code.expr(ExprKind::Struct {
        name: Path {
            module: None,
            name: Ident {
                span,
                ..decl.name.clone()
            },
        },
        fields: decl.fields.iter().map(read).collect(),
    });
    let args = decl.type_params.iter();
    let args = args.map(|param| code.ty(&param.name.name, Vec::new()));
    let this = code.ty(&decl.name.name, args.collect());
    let ret = code.ty("Result", vec![this, code.ty("String", Vec::new())]);
    let param = Param {
        name: code.ident("json"),
        mode: Mode::Read,
        ty: code.ty("Json", Vec::new()),
    };
    let body = vec![
        code.stmt(StmtKind::Expr(check)),
        code.stmt(StmtKind::Return(Some(code.call("Ok", vec![value])))),
    ];
    code.func(FROM_JSON, vec![param], ret, body, decl)
}

fn arg(expr: Expr) -> Arg {
    let mutable = false;
    Arg { mutable, expr }
}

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

    fn call(&self, name: &str, args: Vec<Expr>) -> Expr {
        self.expr(ExprKind::Call {
            name: self.ident(name),
            args: args.into_iter().map(arg).collect(),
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

    fn func(
        &self,
        name: &str,
        params: Vec<Param>,
        ret: TypeExpr,
        stmts: Vec<Stmt>,
        decl: &Struct,
    ) -> Func {
        // This is as much work as the declaration is long.
        let last = decl.fields.last().map_or(self.0, |field| field.ty.span);
        Func {
            public: true,
            name: self.ident(name),
            type_params: Vec::new(),
            receiver: None,
            params,
            ret: Some(ret),
            has_body: true,
            is_derived: true,
            body: Block {
                stmts,
                span: decl.name.span.to(last),
            },
        }
    }
}
