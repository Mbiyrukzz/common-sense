//! Declarations of structs and enums, built-in generic types, and the names and
//! sizes of types.

use std::collections::HashMap;

use cns_syntax::ast::{self, Ident, TypeExpr};
use cns_syntax::{Diagnostic, Span};

use crate::hir::{Enum, EnumId, EnumKind, Field, List, Map, Struct, Type, Variant};
use crate::names::closest;

const PRIMITIVES: [(&str, Type); 4] = [
    ("Int", Type::Int),
    ("Float", Type::Float),
    ("Bool", Type::Bool),
    ("String", Type::String),
];

/// Built-in types that contain other types, with an example for each.
const GENERICS: [(&str, &str); 4] = [
    ("Option", "Option<Int>"),
    ("Result", "Result<Int, String>"),
    ("List", "List<Int>"),
    ("Map", "Map<String, Int>"),
];

/// The most values a type may hold, counting everything inside it. Each one
/// can take up a register.
const MAX_VALUES: usize = 256;
/// How deeply types may contain other types.
const MAX_NESTING: usize = 32;

pub struct Types<'a> {
    ids: HashMap<&'a str, Type>,
    pub structs: Vec<Struct>,
    /// The declared enums, then every `Option` and `Result` in use.
    pub enums: Vec<Enum>,
    /// Finds the enum for an `Option` or `Result` that was used before.
    instances: HashMap<(EnumKind, Vec<Type>), EnumId>,
    /// Every type of List and Map in use.
    pub lists: Vec<List>,
    pub maps: Vec<Map>,
    list_ids: HashMap<Type, Type>,
    map_ids: HashMap<(Type, Type), Type>,
    /// How many generic types are nested in each generic type.
    generics: HashMap<Type, usize>,
    sizes: HashMap<Type, Size>,
    /// False while declarations are being read and sizes are not known yet.
    declared: bool,
    /// What to check once they are, and where each type was written.
    unmeasured: Vec<(Type, Span)>,
    unchecked_keys: Vec<(Type, Span)>,
}

impl<'a> Types<'a> {
    pub fn declare(program: &'a ast::Program, diags: &mut Vec<Diagnostic>) -> Self {
        let structs = program.structs.iter().map(|decl| &decl.name);
        let structs = structs.enumerate().map(|(id, n)| (n, Type::Struct(id)));
        let enums = program.enums.iter().map(|decl| &decl.name);
        let enums = enums.enumerate().map(|(id, n)| (n, Type::Enum(id)));
        let mut declarations: Vec<(&Ident, Type)> = structs.chain(enums).collect();
        declarations.sort_by_key(|(name, _)| name.span.start);

        let mut ids = HashMap::new();
        let mut spans: HashMap<&str, Span> = HashMap::new();
        for &(name, ty) in &declarations {
            let builtin = |known: &str| known == name.name;
            if PRIMITIVES.iter().any(|(known, _)| builtin(known))
                || GENERICS.iter().any(|(known, _)| builtin(known))
            {
                diags.push(Diagnostic::new(
                    "E0301",
                    name.span,
                    format!("`{}` is a built-in type", name.name),
                    "choose another name",
                ));
            } else if let Some(&first) = spans.get(name.name.as_str()) {
                diags.push(
                    Diagnostic::new(
                        "E0301",
                        name.span,
                        format!("type `{}` is defined twice", name.name),
                        "second definition",
                    )
                    .note(first, "first definition"),
                );
            } else {
                ids.insert(name.name.as_str(), ty);
                spans.insert(&name.name, name.span);
            }
        }

        let mut types = Types {
            ids,
            structs: Vec::new(),
            enums: Vec::new(),
            instances: HashMap::new(),
            lists: Vec::new(),
            maps: Vec::new(),
            list_ids: HashMap::new(),
            map_ids: HashMap::new(),
            generics: HashMap::new(),
            sizes: HashMap::new(),
            declared: false,
            unmeasured: Vec::new(),
            unchecked_keys: Vec::new(),
        };
        // All names are entered before anything is looked up. That also gives
        // the declared enums the first ids, as more are added on the way.
        for decl in &program.structs {
            types.structs.push(Struct {
                name: decl.name.name.clone(),
                fields: Vec::new(),
            });
        }
        for decl in &program.enums {
            types.enums.push(Enum {
                name: decl.name.name.clone(),
                kind: EnumKind::Declared,
                variants: Vec::new(),
                moves: false,
            });
        }
        for (id, decl) in program.structs.iter().enumerate() {
            types.structs[id].fields = types.fields(decl, diags);
        }
        for (id, decl) in program.enums.iter().enumerate() {
            types.enums[id].variants = types.variants(decl, diags);
        }
        types.declared = true;
        for (name, ty) in declarations {
            types.measure(ty, name.span, 1, diags);
        }
        // Those in a List or Map are not part of what contains it.
        for (ty, span) in std::mem::take(&mut types.unmeasured) {
            types.measure(ty, span, 1, diags);
        }
        for (ty, span) in std::mem::take(&mut types.unchecked_keys) {
            types.check_key(ty, span, diags);
        }
        types
    }

    fn fields(&mut self, decl: &ast::Struct, diags: &mut Vec<Diagnostic>) -> Vec<Field> {
        let names = decl.fields.iter().map(|field| &field.name);
        check_members("struct", "field", &decl.name, names, diags);
        decl.fields
            .iter()
            .map(|field| Field {
                name: field.name.name.clone(),
                ty: self.resolve(&field.ty, diags),
            })
            .collect()
    }

    fn variants(&mut self, decl: &ast::Enum, diags: &mut Vec<Diagnostic>) -> Vec<Variant> {
        let names = decl.variants.iter().map(|variant| &variant.name);
        check_members("enum", "variant", &decl.name, names, diags);
        decl.variants
            .iter()
            .map(|variant| Variant {
                name: variant.name.name.clone(),
                payload: variant
                    .payload
                    .iter()
                    .map(|ty| self.resolve(ty, diags))
                    .collect(),
            })
            .collect()
    }

    /// The struct or enum with this name.
    pub fn declared(&self, name: &str) -> Option<Type> {
        self.ids.get(name).copied()
    }

    pub fn declared_names(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.ids.keys().copied()
    }

    pub fn resolve(&mut self, ty: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Type {
        let name = ty.name.name.as_str();
        let args: Vec<Type> = ty.args.iter().map(|arg| self.resolve(arg, diags)).collect();

        if let Some((_, example)) = GENERICS.iter().find(|(known, _)| *known == name) {
            let wanted = match name {
                "Option" | "List" => 1,
                _ => 2,
            };
            if args.len() != wanted {
                let plural = if wanted == 1 { "" } else { "s" };
                diags.push(
                    Diagnostic::new(
                        "E0304",
                        ty.span,
                        format!("`{name}` needs {wanted} type{plural}"),
                        format!("{} given", args.len()),
                    )
                    .help(format!("for example `{example}`")),
                );
                return Type::Error;
            }
            return match name {
                "Option" => self.instance(EnumKind::Option, args, ty.span, diags),
                "Result" => self.instance(EnumKind::Result, args, ty.span, diags),
                "List" => self.list(args[0], ty.span, diags),
                _ => self.map(args[0], args[1], ty.span, diags),
            };
        }

        let primitive = PRIMITIVES.iter().find(|(known, _)| *known == name);
        let found = primitive.map(|&(_, ty)| ty).or_else(|| self.declared(name));
        let Some(found) = found else {
            let names = PRIMITIVES.iter().map(|&(known, _)| known);
            let names = names.chain(GENERICS.iter().map(|&(known, _)| known));
            let help = match closest(name, names.chain(self.declared_names())) {
                Some(similar) => format!("did you mean `{similar}`?"),
                None => "define it with `struct` or `enum`; the built-in types are \
                         Int, Float, Bool, String, Option, Result, List and Map"
                    .to_string(),
            };
            diags.push(
                Diagnostic::new(
                    "E0304",
                    ty.name.span,
                    format!("unknown type `{name}`"),
                    "not a type",
                )
                .help(help),
            );
            return Type::Error;
        };
        if !args.is_empty() {
            diags.push(Diagnostic::new(
                "E0304",
                ty.span,
                format!("`{name}` does not take other types"),
                format!("write only `{name}`"),
            ));
            return Type::Error;
        }
        found
    }

    /// Notes that `ty` is a generic type with these types in it. Returns false
    /// after reporting that it is nested too deeply.
    fn nest(&mut self, ty: Type, args: &[Type], span: Span, diags: &mut Vec<Diagnostic>) -> bool {
        let depth = |ty: &Type| self.generics.get(ty).copied().unwrap_or(0);
        let depth = 1 + args.iter().map(depth).max().unwrap_or(0);
        if depth > MAX_NESTING {
            diags.push(Diagnostic::new(
                "E0318",
                span,
                format!("type `{}` is too large", self.name(ty)),
                format!("types can nest {MAX_NESTING} levels"),
            ));
            return false;
        }
        self.generics.insert(ty, depth);
        true
    }

    pub fn list(&mut self, item: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        if item == Type::Error {
            return Type::Error;
        }
        if let Some(&known) = self.list_ids.get(&item) {
            return known;
        }
        let ty = Type::List(self.lists.len());
        let name = format!("List<{}>", self.name(item));
        self.lists.push(List { name, item });
        if !self.nest(ty, &[item], span, diags) {
            return Type::Error;
        }
        self.list_ids.insert(item, ty);
        ty
    }

    pub fn map(&mut self, key: Type, value: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        if key == Type::Error || value == Type::Error {
            return Type::Error;
        }
        if let Some(&known) = self.map_ids.get(&(key, value)) {
            return known;
        }
        if !self.declared {
            // Whether an enum has values may not be known yet.
            self.unchecked_keys.push((key, span));
        } else if !self.check_key(key, span, diags) {
            return Type::Error;
        }
        let ty = Type::Map(self.maps.len());
        let name = format!("Map<{}, {}>", self.name(key), self.name(value));
        self.maps.push(Map { name, key, value });
        if !self.nest(ty, &[key, value], span, diags) {
            return Type::Error;
        }
        self.map_ids.insert((key, value), ty);
        ty
    }

    fn check_key(&self, key: Type, span: Span, diags: &mut Vec<Diagnostic>) -> bool {
        let fits = match key {
            Type::Int | Type::Bool | Type::String => true,
            Type::Enum(_) => self.parts(key).is_empty(),
            _ => false,
        };
        if !fits {
            let key = self.name(key);
            diags.push(
                Diagnostic::new(
                    "E0333",
                    span,
                    format!("{key} cannot be the key of a Map"),
                    format!("the keys are {key}"),
                )
                .help("keys can be Int, Bool, String, or an enum without values"),
            );
        }
        fits
    }

    /// The `Option` or `Result` with these types in it.
    pub fn instance(
        &mut self,
        kind: EnumKind,
        args: Vec<Type>,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Type {
        if args.contains(&Type::Error) {
            return Type::Error;
        }
        let key = (kind, args);
        if let Some(&id) = self.instances.get(&key) {
            return Type::Enum(id);
        }
        let variant = |name: &str, payload: Vec<Type>| Variant {
            name: name.to_string(),
            payload,
        };
        let args = &key.1;
        let names: Vec<&str> = args.iter().map(|&ty| self.name(ty)).collect();
        let names = names.join(", ");
        // The successful case comes first; `?` relies on it.
        let (name, variants) = match kind {
            EnumKind::Option => (
                format!("Option<{names}>"),
                vec![variant("Some", vec![args[0]]), variant("None", vec![])],
            ),
            EnumKind::Result => (
                format!("Result<{names}>"),
                vec![variant("Ok", vec![args[0]]), variant("Err", vec![args[1]])],
            ),
            EnumKind::Declared => unreachable!("only built-in enums have instances"),
        };
        let id = self.enums.len();
        self.enums.push(Enum {
            name,
            kind,
            variants,
            moves: false,
        });
        let ty = Type::Enum(id);
        if !self.nest(ty, &key.1, span, diags) {
            return Type::Error;
        }
        if !self.declared {
            self.unmeasured.push((ty, span));
        } else if !self.measure(ty, span, 1, diags) {
            return Type::Error;
        }
        self.instances.insert(key, id);
        ty
    }

    pub fn name(&self, ty: Type) -> &str {
        match ty {
            Type::Int => "Int",
            Type::Float => "Float",
            Type::Bool => "Bool",
            Type::String => "String",
            Type::Struct(id) => &self.structs[id].name,
            Type::Enum(id) => &self.enums[id].name,
            Type::List(id) => &self.lists[id].name,
            Type::Map(id) => &self.maps[id].name,
            Type::Unit => "nothing",
            Type::Error => "unknown",
        }
    }

    /// True if storing or passing on a value of this type moves it. That goes
    /// for structs, lists, maps, and enums that contain one of these. Other
    /// values are copied.
    pub fn moves(&self, ty: Type) -> bool {
        match ty {
            Type::Struct(_) | Type::List(_) | Type::Map(_) => true,
            Type::Enum(id) => self.enums[id].moves,
            _ => false,
        }
    }

    /// The types of the values inside. What is in a List or Map is kept
    /// elsewhere, so that does not count.
    fn parts(&self, ty: Type) -> Vec<Type> {
        match ty {
            Type::Struct(id) => self.structs[id].fields.iter().map(|f| f.ty).collect(),
            Type::Enum(id) => {
                let variants = self.enums[id].variants.iter();
                variants.flat_map(|v| v.payload.iter().copied()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Works out the size of a type and everything in it. Returns false after
    /// reporting that the type is too large or contains itself.
    ///
    /// `span` is what to point at, and `depth` is how many types are being
    /// measured, including this one.
    fn measure(&mut self, ty: Type, span: Span, depth: usize, diags: &mut Vec<Diagnostic>) -> bool {
        if self.sizes.contains_key(&ty) {
            return true;
        }
        self.sizes.insert(ty, Size::Open);
        // An enum also holds which variant it is.
        let mut values = usize::from(matches!(ty, Type::Enum(_)));
        let mut nesting = 1;
        let mut moves = matches!(ty, Type::Struct(_));
        let mut fits = true;
        let mut limit = None;
        for part in self.parts(ty) {
            if !matches!(part, Type::Struct(_) | Type::Enum(_)) {
                values += 1;
                moves |= self.moves(part);
                continue;
            }
            if depth == MAX_NESTING && !self.sizes.contains_key(&part) {
                limit = Some(format!("types can nest {MAX_NESTING} levels"));
                break;
            }
            self.measure(part, span, depth + 1, diags);
            match self.sizes[&part] {
                Size::Known {
                    values: inner_values,
                    nesting: inner_nesting,
                    moves: inner_moves,
                } => {
                    values += inner_values;
                    nesting = nesting.max(1 + inner_nesting);
                    moves |= inner_moves;
                }
                // Still being measured, so `part` is somewhere above.
                Size::Open => {
                    diags.push(
                        Diagnostic::new(
                            "E0318",
                            span,
                            format!("type `{}` contains itself", self.name(part)),
                            "it would never end",
                        )
                        .help(format!("put it in a list: `List<{}>`", self.name(part))),
                    );
                    fits = false;
                }
            }
        }
        if values > MAX_VALUES {
            limit = Some(format!(
                "a type can hold {MAX_VALUES} values, including those inside it"
            ));
        } else if nesting > MAX_NESTING {
            limit = Some(format!("types can nest {MAX_NESTING} levels"));
        }
        if let Some(limit) = limit {
            let message = format!("type `{}` is too large", self.name(ty));
            diags.push(Diagnostic::new("E0318", span, message, limit));
            fits = false;
        }
        if !fits {
            // Reported here, so not again in every type that contains it.
            (values, nesting) = (1, 1);
        }
        if let Type::Enum(id) = ty {
            self.enums[id].moves = moves;
        }
        let size = Size::Known {
            values,
            nesting,
            moves,
        };
        self.sizes.insert(ty, size);
        fits
    }
}

/// Checks the names in a declaration: at least one, and none twice.
fn check_members<'n>(
    kind: &str,
    member: &str,
    name: &Ident,
    members: impl Iterator<Item = &'n Ident>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut seen: HashMap<&str, Span> = HashMap::new();
    for item in members {
        if let Some(first) = seen.insert(&item.name, item.span) {
            diags.push(twice(member, item, first));
        }
    }
    if seen.is_empty() {
        diags.push(Diagnostic::new(
            "E0318",
            name.span,
            format!("{kind} `{}` has no {member}s", name.name),
            format!("needs at least one {member}"),
        ));
    }
}

pub fn twice(member: &str, item: &Ident, first: Span) -> Diagnostic {
    Diagnostic::new(
        "E0317",
        item.span,
        format!("{member} `{}` appears twice", item.name),
        "second one",
    )
    .note(first, "first one")
}

#[derive(Clone, Copy)]
enum Size {
    /// Being measured: meeting it again means the type contains itself.
    Open,
    Known {
        values: usize,
        nesting: usize,
        moves: bool,
    },
}
