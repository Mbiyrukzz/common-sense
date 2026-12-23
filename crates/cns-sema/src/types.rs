//! Struct declarations, and the names of types.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident};
use cns_syntax::{Diagnostic, Span};

use crate::hir::{Field, Struct, StructId, Type};
use crate::names::closest;

const PRIMITIVES: [(&str, Type); 4] = [
    ("Int", Type::Int),
    ("Float", Type::Float),
    ("Bool", Type::Bool),
    ("String", Type::String),
];

/// The most values a struct may hold, counting those in structs inside it.
/// Each one occupies a register.
const MAX_VALUES: usize = 256;
/// How deeply structs may contain other structs.
const MAX_NESTING: usize = 32;

pub struct Types<'a> {
    ids: HashMap<&'a str, StructId>,
    pub structs: Vec<Struct>,
}

impl<'a> Types<'a> {
    pub fn declare(program: &'a ast::Program, diags: &mut Vec<Diagnostic>) -> Self {
        let mut ids = HashMap::new();
        for (id, decl) in program.structs.iter().enumerate() {
            let name = &decl.name;
            if PRIMITIVES.iter().any(|&(p, _)| p == name.name) {
                diags.push(Diagnostic::new(
                    "E0301",
                    name.span,
                    format!("`{}` is a built-in type", name.name),
                    "choose another name",
                ));
            } else if let Some(&first) = ids.get(name.name.as_str()) {
                let first: &ast::Struct = &program.structs[first];
                diags.push(
                    Diagnostic::new(
                        "E0301",
                        name.span,
                        format!("struct `{}` is defined twice", name.name),
                        "second definition",
                    )
                    .note(first.name.span, "first definition"),
                );
            } else {
                ids.insert(name.name.as_str(), id);
            }
        }

        let mut types = Types {
            ids,
            structs: Vec::new(),
        };
        for decl in &program.structs {
            let fields = types.fields(decl, diags);
            types.structs.push(Struct {
                name: decl.name.name.clone(),
                fields,
            });
        }
        let mut sizes = Sizes {
            decls: &program.structs,
            structs: &types.structs,
            known: vec![Size::Unknown; types.structs.len()],
            diags,
        };
        for id in 0..types.structs.len() {
            sizes.measure(id, 1);
        }
        types
    }

    fn fields(&self, decl: &ast::Struct, diags: &mut Vec<Diagnostic>) -> Vec<Field> {
        if decl.fields.is_empty() {
            diags.push(Diagnostic::new(
                "E0318",
                decl.name.span,
                format!("struct `{}` has no fields", decl.name.name),
                "needs at least one field",
            ));
        }
        let mut seen: HashMap<&str, Span> = HashMap::new();
        for field in &decl.fields {
            if let Some(first) = seen.insert(&field.name.name, field.name.span) {
                diags.push(
                    Diagnostic::new(
                        "E0317",
                        field.name.span,
                        format!("field `{}` appears twice", field.name.name),
                        "second one",
                    )
                    .note(first, "first one"),
                );
            }
        }
        decl.fields
            .iter()
            .map(|field| Field {
                name: field.name.name.clone(),
                ty: self.resolve(&field.ty, diags),
            })
            .collect()
    }

    pub fn struct_id(&self, name: &str) -> Option<StructId> {
        self.ids.get(name).copied()
    }

    pub fn struct_names(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.ids.keys().copied()
    }

    pub fn resolve(&self, ty: &Ident, diags: &mut Vec<Diagnostic>) -> Type {
        let name = ty.name.as_str();
        if let Some(&(_, ty)) = PRIMITIVES.iter().find(|(p, _)| *p == name) {
            return ty;
        }
        if let Some(id) = self.struct_id(name) {
            return Type::Struct(id);
        }
        let names = PRIMITIVES.iter().map(|&(p, _)| p);
        let help = match closest(name, names.chain(self.struct_names())) {
            Some(similar) => format!("did you mean `{similar}`?"),
            None => {
                "the built-in types are Int, Float, Bool and String; define others with `struct`"
                    .to_string()
            }
        };
        diags.push(
            Diagnostic::new(
                "E0304",
                ty.span,
                format!("unknown type `{name}`"),
                "not a type",
            )
            .help(help),
        );
        Type::Error
    }

    pub fn name(&self, ty: Type) -> &str {
        match ty {
            Type::Int => "Int",
            Type::Float => "Float",
            Type::Bool => "Bool",
            Type::String => "String",
            Type::Struct(id) => &self.structs[id].name,
            Type::Unit => "nothing",
            Type::Error => "unknown",
        }
    }
}

#[derive(Clone, Copy)]
enum Size {
    Unknown,
    /// Being measured: meeting it again means the struct contains itself.
    Open,
    Known {
        values: usize,
        nesting: usize,
    },
}

struct Sizes<'t> {
    decls: &'t [ast::Struct],
    structs: &'t [Struct],
    known: Vec<Size>,
    diags: &'t mut Vec<Diagnostic>,
}

impl Sizes<'_> {
    /// Returns the number of values in a struct and how deeply it nests.
    /// `depth` is how many structs are being measured, including this one.
    fn measure(&mut self, id: StructId, depth: usize) -> (usize, usize) {
        if let Size::Known { values, nesting } = self.known[id] {
            return (values, nesting);
        }
        self.known[id] = Size::Open;
        let decl = &self.decls[id];
        let (mut values, mut nesting) = (0, 1);
        let mut too_deep = false;
        for (field, field_decl) in self.structs[id].fields.iter().zip(&decl.fields) {
            let Type::Struct(inner) = field.ty else {
                values += 1;
                continue;
            };
            if matches!(self.known[inner], Size::Open) {
                self.diags.push(
                    Diagnostic::new(
                        "E0318",
                        field_decl.ty.span,
                        format!("struct `{}` contains itself", self.structs[inner].name),
                        "it would never end",
                    )
                    .note(self.decls[inner].name.span, "defined here"),
                );
                values += 1;
            } else if depth == MAX_NESTING {
                too_deep = true;
            } else {
                let (inner_values, inner_nesting) = self.measure(inner, depth + 1);
                values += inner_values;
                nesting = nesting.max(1 + inner_nesting);
            }
        }
        if values > MAX_VALUES || nesting > MAX_NESTING || too_deep {
            let limit = if values > MAX_VALUES {
                format!("a struct can hold {MAX_VALUES} values, including those inside it")
            } else {
                format!("structs can nest {MAX_NESTING} levels")
            };
            self.diags.push(Diagnostic::new(
                "E0318",
                decl.name.span,
                format!("struct `{}` is too large", decl.name.name),
                limit,
            ));
            // Reported here, so not again in every struct that contains it.
            (values, nesting) = (1, 1);
        }
        self.known[id] = Size::Known { values, nesting };
        (values, nesting)
    }
}
