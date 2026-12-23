//! Declarations of structs and enums, built-in generic types, and the names and
//! sizes of types.

use std::collections::{HashMap, HashSet};

use cns_syntax::ast::{self, Ident, TypeExpr};
use cns_syntax::{Diagnostic, Span};

use crate::hir::{
    Constraint, Enum, EnumId, EnumKind, Field, List, Map, Param, ParamId, Struct, StructId, Type,
    Variant,
};
use crate::names::closest;

const PRIMITIVES: [(&str, Type); 4] = [
    ("Int", Type::Int),
    ("Float", Type::Float),
    ("Bool", Type::Bool),
    ("String", Type::String),
];

/// Built-in types that contain other types, with an example for each.
const GENERICS: [(&str, Generic, &str); 4] = [
    ("Option", Generic::Option, "Option<Int>"),
    ("Result", Generic::Result, "Result<Int, String>"),
    ("List", Generic::List, "List<Int>"),
    ("Map", Generic::Map, "Map<String, Int>"),
];

/// What a generic type is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Generic {
    Option,
    Result,
    List,
    Map,
    /// A declared struct or enum. The id stands for the type with its own
    /// parameters in it, such as `Pair<A, B>`.
    Struct(StructId),
    Enum(EnumId),
}

/// The most values a type may hold, counting everything inside it. Each one
/// can take up a register.
const MAX_VALUES: usize = 256;
/// How deeply types may contain other types.
const MAX_NESTING: usize = 32;

/// How many types may be written in one, as in `Map<String, List<Int>>`, which
/// has four.
const MAX_WEIGHT: usize = 200;
/// How many different generic types a program may use.
const MAX_GENERICS: usize = 10_000;

pub struct Types<'a> {
    ids: HashMap<&'a str, Type>,
    /// The declared structs, then every version of a generic one in use.
    pub structs: Vec<Struct>,
    /// The declared enums, then every `Option`, `Result` and version of a
    /// generic one in use.
    pub enums: Vec<Enum>,
    /// Every type of List and Map in use.
    pub lists: Vec<List>,
    pub maps: Vec<Map>,
    /// The parameters of all generic functions and types.
    pub params: Vec<Param>,
    /// The parameters of each declared struct or enum that has any.
    own_params: HashMap<Type, Vec<ParamId>>,
    /// What the type parameters around the current code stand for.
    pub scope: HashMap<String, Type>,
    /// Finds generic types that were used before.
    instances: HashMap<(Generic, Vec<Type>), Type>,
    generics: HashMap<Type, Instance>,
    /// Generic types whose declaration has an error that was reported.
    broken: HashSet<Generic>,
    sizes: HashMap<Type, Size>,
    /// False while declarations are being read and sizes are not known yet.
    declared: bool,
    settling: bool,
    /// What is left to do for new types, and where each was written.
    unfilled: Vec<(Type, Span)>,
    unmeasured: Vec<(Type, Span)>,
    unchecked: Vec<Requirement>,
}

/// A generic type with certain types in it.
struct Instance {
    generic: Generic,
    args: Vec<Type>,
    nesting: usize,
    weight: usize,
    /// True if it contains a parameter.
    open: bool,
}

/// A constraint on a type that takes the place of a parameter.
struct Requirement {
    ty: Type,
    constraint: Constraint,
    /// Missing for the key of a Map.
    param: Option<ParamId>,
    span: Span,
}

/// What is known about type parameters while looking at how they are used.
pub struct Found {
    pub params: Vec<ParamId>,
    pub types: Vec<Option<Type>>,
}

impl Found {
    pub fn new(params: &[ParamId]) -> Self {
        Found {
            params: params.to_vec(),
            types: vec![None; params.len()],
        }
    }

    fn get(&self, param: ParamId) -> Option<Type> {
        let index = self.params.iter().position(|&p| p == param)?;
        self.types[index]
    }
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
            if is_builtin(&name.name) {
                diags.push(builtin_name(name));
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
            lists: Vec::new(),
            maps: Vec::new(),
            params: Vec::new(),
            own_params: HashMap::new(),
            scope: HashMap::new(),
            instances: HashMap::new(),
            generics: HashMap::new(),
            broken: HashSet::new(),
            sizes: HashMap::new(),
            declared: false,
            settling: false,
            unfilled: Vec::new(),
            unmeasured: Vec::new(),
            unchecked: Vec::new(),
        };
        // All names are entered before anything is looked up. That also gives
        // the declared types the first ids, as more are added on the way.
        for (id, decl) in program.structs.iter().enumerate() {
            let name = types.own(Type::Struct(id), &decl.name, &decl.type_params, diags);
            types.structs.push(Struct {
                name,
                fields: Vec::new(),
            });
        }
        for (id, decl) in program.enums.iter().enumerate() {
            let name = types.own(Type::Enum(id), &decl.name, &decl.type_params, diags);
            types.enums.push(Enum {
                name,
                kind: EnumKind::Declared,
                variants: Vec::new(),
                moves: false,
            });
        }
        for (id, decl) in program.structs.iter().enumerate() {
            types.enter(Type::Struct(id));
            let fields = types.fields(decl, diags);
            let used: Vec<Type> = fields.iter().map(|field| field.ty).collect();
            types.check_used(&decl.type_params, &used, "field", diags);
            types.structs[id].fields = fields;
        }
        for (id, decl) in program.enums.iter().enumerate() {
            types.enter(Type::Enum(id));
            let variants = types.variants(decl, diags);
            let used: Vec<Type> = variants.iter().flat_map(|v| v.payload.clone()).collect();
            types.check_used(&decl.type_params, &used, "variant", diags);
            types.enums[id].variants = variants;
        }
        types.scope.clear();
        types.declared = true;
        types.fill(diags);
        // Generic ones go first. If there is something wrong with one, that is
        // not reported again for each of its versions.
        declarations.sort_by_key(|(_, ty)| !types.own_params.contains_key(ty));
        for (name, ty) in declarations {
            if !types.measure(ty, name.span, 1, diags)
                && let Some(instance) = types.generics.get(&ty)
            {
                types.broken.insert(instance.generic);
            }
        }
        types.settle(diags);
        types
    }

    /// Enters the parameters of a declared type. Returns its full name.
    fn own(
        &mut self,
        ty: Type,
        name: &Ident,
        params: &[ast::TypeParam],
        diags: &mut Vec<Diagnostic>,
    ) -> String {
        if params.is_empty() {
            return name.name.clone();
        }
        let own = self.declare_params(params, diags);
        let args: Vec<Type> = own.iter().map(|&id| Type::Param(id)).collect();
        let generic = match ty {
            Type::Struct(id) => Generic::Struct(id),
            Type::Enum(id) => Generic::Enum(id),
            _ => unreachable!("only structs and enums are declared"),
        };
        let names: Vec<&str> = params.iter().map(|p| p.name.name.as_str()).collect();
        let full = format!("{}<{}>", name.name, names.join(", "));
        let instance = Instance {
            generic,
            args: args.clone(),
            nesting: 1,
            weight: 1 + args.len(),
            open: true,
        };
        self.generics.insert(ty, instance);
        self.instances.insert((generic, args), ty);
        self.own_params.insert(ty, own);
        full
    }

    /// Makes the names of a declared type's parameters known.
    fn enter(&mut self, ty: Type) {
        let params = self.own_params(ty).to_vec();
        self.enter_params(&params);
    }

    pub fn enter_params(&mut self, params: &[ParamId]) {
        let named = |&id: &ParamId| (self.params[id].name.clone(), Type::Param(id));
        self.scope = params.iter().map(named).collect();
    }

    /// The parameters of a declared struct or enum.
    pub fn own_params(&self, ty: Type) -> &[ParamId] {
        self.own_params.get(&ty).map_or(&[], Vec::as_slice)
    }

    pub fn declare_params(
        &mut self,
        params: &[ast::TypeParam],
        diags: &mut Vec<Diagnostic>,
    ) -> Vec<ParamId> {
        let mut seen: HashMap<&str, Span> = HashMap::new();
        let mut ids = Vec::new();
        for param in params {
            let name = &param.name;
            if is_builtin(&name.name) {
                diags.push(builtin_name(name));
            } else if self.ids.contains_key(name.name.as_str()) {
                diags.push(Diagnostic::new(
                    "E0301",
                    name.span,
                    format!("`{}` is already a type", name.name),
                    "choose another name",
                ));
            }
            if let Some(first) = seen.insert(&name.name, name.span) {
                diags.push(twice("type parameter", name, first));
            }
            let mut constraints = Vec::new();
            for wanted in &param.constraints {
                let known = Constraint::ALL
                    .iter()
                    .find(|(name, _)| *name == wanted.name);
                if let Some(&(_, constraint)) = known {
                    constraints.push(constraint);
                    continue;
                }
                let names = || Constraint::ALL.iter().map(|&(name, _)| name);
                let help = match closest(&wanted.name, names()) {
                    Some(similar) => format!("did you mean `{similar}`?"),
                    None => format!("there are: {}", names().collect::<Vec<_>>().join(", ")),
                };
                diags.push(
                    Diagnostic::new(
                        "E0304",
                        wanted.span,
                        format!("unknown constraint `{}`", wanted.name),
                        "not something a type can be limited to",
                    )
                    .help(help),
                );
            }
            ids.push(self.params.len());
            self.params.push(Param {
                name: name.name.clone(),
                constraints,
            });
        }
        ids
    }

    /// Reports parameters that are in none of these types: nothing could ever
    /// tell what they stand for. They have to be in scope.
    pub fn check_used(
        &self,
        params: &[ast::TypeParam],
        types: &[Type],
        place: &str,
        diags: &mut Vec<Diagnostic>,
    ) {
        for param in params {
            let name = &param.name;
            if is_builtin(&name.name) {
                // Means the built-in type, which was reported.
                continue;
            }
            let ty = self.scope[&name.name];
            if !types.iter().any(|&used| self.mentions(used, ty)) && !types.contains(&Type::Error) {
                diags.push(Diagnostic::new(
                    "E0335",
                    name.span,
                    format!("type `{}` is not used", name.name),
                    format!("not in the type of any {place}"),
                ));
            }
        }
    }

    pub fn mentions(&self, ty: Type, wanted: Type) -> bool {
        ty == wanted
            || self.generics.get(&ty).is_some_and(|instance| {
                let mut args = instance.args.iter();
                args.any(|&arg| self.mentions(arg, wanted))
            })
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

        let builtin = GENERICS.iter().find(|(known, ..)| *known == name);
        let primitive = PRIMITIVES.iter().find(|(known, _)| *known == name);
        let found = primitive
            .map(|&(_, ty)| ty)
            .or_else(|| self.scope.get(name).copied())
            .or_else(|| self.declared(name));
        let (generic, wanted, example) = match (builtin, found) {
            (Some(&(_, generic, example)), _) => {
                let wanted = match generic {
                    Generic::Option | Generic::List => 1,
                    _ => 2,
                };
                (Some(generic), wanted, example.to_string())
            }
            (None, Some(found)) => match self.own_params(found).len() {
                0 => (None, 0, String::new()),
                wanted => {
                    let generic = self.generics[&found].generic;
                    (Some(generic), wanted, self.name(found).to_string())
                }
            },
            (None, None) => {
                let names = PRIMITIVES.iter().map(|&(known, _)| known);
                let names = names.chain(GENERICS.iter().map(|&(known, ..)| known));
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
            }
        };
        match generic {
            Some(generic) if args.len() == wanted => self.apply(generic, args, ty.span, diags),
            Some(_) => {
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
                Type::Error
            }
            None if !args.is_empty() => {
                diags.push(Diagnostic::new(
                    "E0304",
                    ty.span,
                    format!("`{name}` does not take other types"),
                    format!("write only `{name}`"),
                ));
                Type::Error
            }
            None => found.unwrap_or(Type::Error),
        }
    }

    pub fn list(&mut self, item: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        self.apply(Generic::List, vec![item], span, diags)
    }

    pub fn map(&mut self, key: Type, value: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        self.apply(Generic::Map, vec![key, value], span, diags)
    }

    pub fn option(&mut self, value: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        self.apply(Generic::Option, vec![value], span, diags)
    }

    /// The generic type with these types in it.
    pub fn apply(
        &mut self,
        generic: Generic,
        args: Vec<Type>,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Type {
        if args.contains(&Type::Error) || self.broken.contains(&generic) {
            return Type::Error;
        }
        let key = (generic, args);
        if let Some(&known) = self.instances.get(&key) {
            return known;
        }
        let args = &key.1;
        let base = match generic {
            Generic::Struct(id) => self.structs[id].name.split('<').next(),
            Generic::Enum(id) => self.enums[id].name.split('<').next(),
            _ => GENERICS.iter().find(|g| g.1 == generic).map(|g| g.0),
        };
        let base = base.unwrap_or_default();
        let Some(instance) = self.instance(generic, args, base, span, diags) else {
            return Type::Error;
        };
        let names: Vec<&str> = args.iter().map(|&ty| self.name(ty)).collect();
        let name = format!("{base}<{}>", names.join(", "));

        let new_enum = |kind, variants: Vec<(&str, Vec<Type>)>| Enum {
            name: name.clone(),
            kind,
            variants: variants
                .into_iter()
                .map(|(name, payload)| Variant {
                    name: name.to_string(),
                    payload,
                })
                .collect(),
            moves: false,
        };
        let ty = match generic {
            Generic::List => {
                self.lists.push(List {
                    name,
                    item: args[0],
                    is_open: instance.open,
                });
                Type::List(self.lists.len() - 1)
            }
            Generic::Map => {
                self.maps.push(Map {
                    name,
                    key: args[0],
                    value: args[1],
                    is_open: instance.open,
                });
                Type::Map(self.maps.len() - 1)
            }
            // The successful case comes first; `?` relies on it.
            Generic::Option => {
                let variants = vec![("Some", vec![args[0]]), ("None", vec![])];
                self.enums.push(new_enum(EnumKind::Option, variants));
                Type::Enum(self.enums.len() - 1)
            }
            Generic::Result => {
                let variants = vec![("Ok", vec![args[0]]), ("Err", vec![args[1]])];
                self.enums.push(new_enum(EnumKind::Result, variants));
                Type::Enum(self.enums.len() - 1)
            }
            Generic::Enum(_) => {
                self.enums.push(new_enum(EnumKind::Declared, vec![]));
                Type::Enum(self.enums.len() - 1)
            }
            Generic::Struct(_) => {
                self.structs.push(Struct {
                    name,
                    fields: Vec::new(),
                });
                Type::Struct(self.structs.len() - 1)
            }
        };
        match generic {
            Generic::List => {}
            Generic::Map => self.unchecked.push(Requirement {
                ty: args[0],
                constraint: Constraint::Key,
                param: None,
                span,
            }),
            Generic::Option | Generic::Result => self.unmeasured.push((ty, span)),
            Generic::Struct(_) | Generic::Enum(_) => {
                self.unfilled.push((ty, span));
                self.unmeasured.push((ty, span));
                for (param, &ty) in self.declared_params(generic).to_vec().into_iter().zip(args) {
                    let constraints = self.params[param].constraints.iter();
                    let required = constraints.map(|&constraint| Requirement {
                        ty,
                        constraint,
                        param: Some(param),
                        span,
                    });
                    self.unchecked.extend(required);
                }
            }
        }
        self.generics.insert(ty, instance);
        self.instances.insert(key, ty);
        if self.declared && !self.settling && !self.settle(diags) {
            return Type::Error;
        }
        ty
    }

    fn declared_params(&self, generic: Generic) -> &[ParamId] {
        match generic {
            Generic::Struct(id) => self.own_params(Type::Struct(id)),
            Generic::Enum(id) => self.own_params(Type::Enum(id)),
            _ => &[],
        }
    }

    /// Notes how large a new generic type is. Returns nothing after reporting
    /// that it goes too far. Code can ask for endlessly many types, such as a
    /// function on `T` that calls itself with a `List<T>`.
    fn instance(
        &self,
        generic: Generic,
        args: &[Type],
        name: &str,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Instance> {
        let (mut nesting, mut weight, mut open) = (1, 1, false);
        for arg in args {
            match self.generics.get(arg) {
                Some(inner) => {
                    nesting = nesting.max(1 + inner.nesting);
                    weight += inner.weight;
                    open |= inner.open;
                }
                None => {
                    weight += 1;
                    open |= matches!(arg, Type::Param(_));
                }
            }
        }
        let limit = if nesting > MAX_NESTING {
            format!("types can nest {MAX_NESTING} levels")
        } else if weight > MAX_WEIGHT {
            format!("made of more than {MAX_WEIGHT} types")
        } else if self.generics.len() >= MAX_GENERICS {
            format!("a program can use {MAX_GENERICS} generic types")
        } else {
            return Some(Instance {
                generic,
                args: args.to_vec(),
                nesting,
                weight,
                open,
            });
        };
        // The same place can lead to very many of these.
        if !diags.iter().any(|d| d.code == "E0318" && d.span == span) {
            let message = format!("this makes a type `{name}<...>` that is too large");
            diags.push(Diagnostic::new("E0318", span, message, limit));
        }
        None
    }

    /// Completes new types. Returns false after reporting a problem with them.
    fn settle(&mut self, diags: &mut Vec<Diagnostic>) -> bool {
        let before = diags.len();
        self.settling = true;
        self.fill(diags);
        for (ty, span) in std::mem::take(&mut self.unmeasured) {
            self.measure(ty, span, 1, diags);
        }
        for requirement in std::mem::take(&mut self.unchecked) {
            self.check_requirement(&requirement, diags);
        }
        self.settling = false;
        diags.len() == before
    }

    /// Gives new versions of declared types their fields and variants. These
    /// may need further new types, which are then added to the list.
    fn fill(&mut self, diags: &mut Vec<Diagnostic>) {
        let outer = std::mem::replace(&mut self.settling, true);
        while let Some((ty, span)) = self.unfilled.pop() {
            let instance = &self.generics[&ty];
            let generic = instance.generic;
            let found = Found {
                types: instance.args.iter().copied().map(Some).collect(),
                params: self.declared_params(generic).to_vec(),
            };
            match (ty, generic) {
                (Type::Struct(new), Generic::Struct(id)) => {
                    for i in 0..self.structs[id].fields.len() {
                        let Field { name, ty } = &self.structs[id].fields[i];
                        let (name, ty) = (name.clone(), *ty);
                        let ty = self.replace(ty, &found, span, diags);
                        self.structs[new].fields.push(Field { name, ty });
                    }
                }
                (Type::Enum(new), Generic::Enum(id)) => {
                    for i in 0..self.enums[id].variants.len() {
                        let Variant { name, payload } = &self.enums[id].variants[i];
                        let (name, payload) = (name.clone(), payload.clone());
                        let payload = payload.into_iter();
                        let payload = payload.map(|ty| self.replace(ty, &found, span, diags));
                        let payload = payload.collect();
                        self.enums[new].variants.push(Variant { name, payload });
                    }
                }
                _ => unreachable!("only declared types are filled in"),
            }
        }
        self.settling = outer;
    }

    /// Puts what was found in the place of parameters. Those that are not known
    /// stay.
    pub fn replace(
        &mut self,
        ty: Type,
        found: &Found,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Type {
        if let Type::Param(id) = ty {
            return found.get(id).unwrap_or(ty);
        }
        let Some(instance) = self.generics.get(&ty).filter(|instance| instance.open) else {
            return ty;
        };
        let generic = instance.generic;
        let args = instance.args.clone().into_iter();
        let args = args.map(|arg| self.replace(arg, found, span, diags));
        let args = args.collect();
        self.apply(generic, args, span, diags)
    }

    /// True if there is a parameter in `ty`.
    pub fn is_open(&self, ty: Type) -> bool {
        matches!(ty, Type::Param(_)) || self.generics.get(&ty).is_some_and(|i| i.open)
    }

    /// True if every parameter in `ty` that has to be found is known.
    pub fn is_known(&self, ty: Type, found: &Found) -> bool {
        match ty {
            Type::Param(id) => !found.params.contains(&id) || found.get(id).is_some(),
            _ => self.generics.get(&ty).is_none_or(|instance| {
                !instance.open || instance.args.iter().all(|&arg| self.is_known(arg, found))
            }),
        }
    }

    /// Learns what parameters stand for from a value of type `actual` in a place
    /// for `pattern`. If the two do not fit, that is noticed later.
    pub fn learn(&self, pattern: Type, actual: Type, found: &mut Found) {
        if let Type::Param(id) = pattern {
            if let Some(index) = found.params.iter().position(|&p| p == id)
                && matches!(found.types[index], None | Some(Type::Error))
            {
                found.types[index] = Some(actual);
            }
            return;
        }
        let Some(wanted) = self.generics.get(&pattern).filter(|w| w.open) else {
            return;
        };
        match self.generics.get(&actual) {
            Some(given) if given.generic == wanted.generic => {
                for (&pattern, &actual) in wanted.args.iter().zip(&given.args) {
                    self.learn(pattern, actual, found);
                }
            }
            // After a mistake, what depends on it is not worth reporting.
            None if actual == Type::Error => {
                for &pattern in &wanted.args {
                    self.learn(pattern, Type::Error, found);
                }
            }
            _ => {}
        }
    }

    /// True if values of this type can do this.
    pub fn allows(&self, ty: Type, constraint: Constraint) -> bool {
        use Constraint::*;
        match ty {
            Type::Error => true,
            Type::Param(id) => self.params[id].allows(constraint),
            Type::Int => true,
            Type::Float => constraint != Key,
            Type::Bool | Type::String => constraint != Number,
            // Comparing which variant it is only says everything if there are
            // no values.
            Type::Enum(_) => matches!(constraint, Equal | Key) && self.parts(ty).is_empty(),
            _ => false,
        }
    }

    /// If `ty` is a parameter: how to say that it needs a constraint.
    pub fn constraint_help(&self, ty: Type, needed: Constraint) -> Option<String> {
        let Type::Param(id) = ty else { return None };
        let param = &self.params[id];
        let kept = |c: &Constraint| *c == needed || param.constraints.contains(c);
        let names = Constraint::ALL.iter();
        let names = names.filter(|(_, c)| kept(c) && (*c == needed || !needed.includes(*c)));
        let names: Vec<&str> = names.map(|&(name, _)| name).collect();
        Some(format!(
            "not every type allows this; to require it, write `{}: {}` where it is declared",
            param.name,
            names.join(" + "),
        ))
    }

    fn check_requirement(&self, required: &Requirement, diags: &mut Vec<Diagnostic>) {
        let &Requirement {
            ty,
            constraint,
            param,
            span,
        } = required;
        if self.allows(ty, constraint) {
            return;
        }
        if let Some(param) = param {
            diags.push(self.not_allowed(ty, constraint, param, span));
            return;
        }
        let name = self.name(ty);
        let help = self
            .constraint_help(ty, Constraint::Key)
            .unwrap_or_else(|| {
                "keys can be Int, Bool, String, or an enum without values".to_string()
            });
        diags.push(
            Diagnostic::new(
                "E0333",
                span,
                format!("{name} cannot be the key of a Map"),
                format!("the keys are {name}"),
            )
            .help(help),
        );
    }

    pub fn not_allowed(
        &self,
        ty: Type,
        constraint: Constraint,
        param: ParamId,
        span: Span,
    ) -> Diagnostic {
        let (kind, help_for_known) = match constraint {
            Constraint::Equal => (
                "Equal",
                "that takes a type that works with `==`, such as Int or String",
            ),
            Constraint::Key => (
                "Key",
                "that takes Int, Bool, String, or an enum without values",
            ),
            Constraint::Number => ("Number", "that takes Int or Float"),
            Constraint::Text => ("Text", "that takes Int, Float, Bool or String"),
        };
        let (name, param) = (self.name(ty), &self.params[param].name);
        let help = self.constraint_help(ty, constraint);
        let help = help.unwrap_or(help_for_known.to_string());
        Diagnostic::new(
            "E0334",
            span,
            format!("{name} cannot be used as `{param}`, which has to be `{kind}`"),
            format!("here `{param}` is {name}"),
        )
        .help(help)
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
            Type::Param(id) => &self.params[id].name,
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
            Type::Param(id) => self.params[id].moves(),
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
        let generic = self.generics.get(&ty).map(|instance| instance.generic);
        if generic.is_some_and(|generic| self.broken.contains(&generic)) {
            let size = Size::Known {
                values: 1,
                nesting: 1,
                moves: true,
            };
            self.sizes.insert(ty, size);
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

fn is_builtin(name: &str) -> bool {
    PRIMITIVES.iter().any(|(known, _)| *known == name)
        || GENERICS.iter().any(|(known, ..)| *known == name)
}

fn builtin_name(name: &Ident) -> Diagnostic {
    Diagnostic::new(
        "E0301",
        name.span,
        format!("`{}` is a built-in type", name.name),
        "choose another name",
    )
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
