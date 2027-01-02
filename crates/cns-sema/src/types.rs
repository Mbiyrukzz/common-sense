//! Declarations of structs and enums, built-in generic types, and the names and
//! sizes of types.

use std::collections::{HashMap, HashSet};

use cns_syntax::ast::{self, Ident, Path, TypeExpr};
use cns_syntax::{
    Diagnostic, GODOT, HIDDEN, Program, SQL, STD_BARE, STD_LISTS, STD_RAW, STD_SQL, STD_VECTORS,
    Span, VECTORS, is_std_path,
};

use crate::godot::is_counted;
use crate::hir::{
    Array, Channel, Compound, Constraint, Enum, EnumId, EnumKind, Field, FuncType, List, Map, Mode,
    OnlyOne, Param, ParamId, Pointer, Struct, StructId, Task, TraitId, Type, Variant, Whole,
};
use crate::methods::TO_STRING;
use crate::names::closest;

pub mod layout;
pub mod sizes;
pub mod traits;
use layout::Memory;
use sizes::Sizes;
use traits::{Has, Requires};

const PRIMITIVES: [(&str, Type); 17] = [
    ("Int", Type::Int),
    ("Float", Type::Float),
    ("Decimal", Type::Decimal),
    ("Bool", Type::Bool),
    ("String", Type::String),
    ("Bytes", Type::Bytes),
    ("Date", Type::Date),
    ("Time", Type::Time),
    ("Duration", Type::Duration),
    ("Int8", Type::Small(Whole::Int8)),
    ("Int16", Type::Small(Whole::Int16)),
    ("Int32", Type::Small(Whole::Int32)),
    ("UInt8", Type::Small(Whole::UInt8)),
    ("UInt16", Type::Small(Whole::UInt16)),
    ("UInt32", Type::Small(Whole::UInt32)),
    ("UInt64", Type::Small(Whole::UInt64)),
    ("Float32", Type::Float32),
];

/// What some other languages call a number, and what it is here.
const OTHER_NAMES: [(&str, &str); 8] = [
    ("Int64", "an `Int` has 64 bits"),
    ("Float64", "a `Float` has 64 bits"),
    ("Double", "a `Float` has 64 bits"),
    (
        "UInt",
        "`UInt64` has all 64 bits, and most programs use `Int`",
    ),
    ("Byte", "this is a `UInt8`"),
    ("Vec2", "this is a `Vector2`"),
    ("Vec3", "this is a `Vector3`"),
    ("Vec4", "this is a `Vector4`"),
];

/// The built-in enums. Unlike the types above they are made from others, so they are
/// only there once a program uses them.
const JSON: &str = "Json";
const FILE_ERROR: &str = "FileError";

/// These have functions like a type, but there are no values of them.
pub const FILE: &str = "File";
pub const ENV: &str = "Env";
pub const INPUT: &str = "Input";

pub const CHANNEL: &str = "Channel";
pub const ARRAY: &str = "Array";
/// Only for calls to C, so a program can use this name for a type of its own.
pub const POINTER: &str = "Pointer";

/// Only for `std/sql`.
const LINKS: [(&str, Type); 2] = [("Link", Type::Link), ("OwnLink", Type::OwnLink)];

/// What messages call the type that has a trait. It cannot be written.
const SELF: &str = "Self";

/// Built-in types that contain other types, with an example for each.
const GENERICS: [(&str, Generic, &str); 7] = [
    ("Option", Generic::Option, "Option<Int>"),
    ("Result", Generic::Result, "Result<Int, String>"),
    ("List", Generic::List, "List<Int>"),
    // Any size stands for all of them here.
    (ARRAY, Generic::Array(0), "Array<Int, 80>"),
    ("Map", Generic::Map, "Map<String, Int>"),
    ("Task", Generic::Task, "Task<Int>"),
    (CHANNEL, Generic::Channel, "Channel<Int>"),
];

/// What a generic type is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Generic {
    Option,
    Result,
    List,
    /// With this many elements.
    Array(usize),
    Map,
    /// Contains `Unit` if there is no result. No other type can do that.
    Task,
    Channel,
    Pointer,
    /// A function that may do this with its arguments, by position in `Types::modes`. Contains the
    /// types of these, and then that of the result, which is `Unit` if there is none.
    Func(usize),
    /// A declared struct or enum. The id stands for the type with its own
    /// parameters in it, such as `Pair<A, B>`.
    Struct(StructId),
    Enum(EnumId),
    Trait(TraitId),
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
    /// The declared structs, enums and traits, by module and name.
    pub(crate) ids: HashMap<(usize, &'a str), Type>,
    homes: HashMap<Type, Home>,
    /// For each module, what it calls the modules it imports.
    imports: Vec<HashMap<&'a str, usize>>,
    /// For each module, such as `shop/orders`.
    paths: Vec<&'a str>,
    /// The module that the current code is in.
    pub module: usize,
    /// The declared structs, then every version of a generic one in use.
    pub structs: Vec<Struct>,
    /// The declared enums, then every `Option`, `Result` and version of a
    /// generic one in use.
    pub enums: Vec<Enum>,
    /// Every type of List, Array, Map, Task and Channel in use.
    pub lists: Vec<List>,
    pub arrays: Vec<Array>,
    pub maps: Vec<Map>,
    pub tasks: Vec<Task>,
    pub channels: Vec<Channel>,
    pub pointers: Vec<Pointer>,
    pub functions: Vec<FuncType>,
    /// All ways in which functions of these types treat their arguments.
    modes: Vec<Vec<Mode>>,
    /// The parameters of all generic functions and types.
    pub params: Vec<Param>,
    /// The parameters of each declared struct or enum that has any.
    own_params: HashMap<Type, Vec<ParamId>>,
    /// How many traits there are, counting each version of a generic one in use.
    traits: usize,
    /// The traits that each declared struct or enum says it has, and where.
    implemented: HashMap<Type, Vec<Has>>,
    /// What each declared trait requires.
    requires: HashMap<Type, Requires>,
    /// For each declared trait, the parameter that stands for the type that has
    /// it.
    selves: Vec<ParamId>,
    /// The declared types with a `to_string` method.
    with_text: HashSet<Type>,
    /// The declared types with `ToJson`, `FromJson` or `sql.Row`, and where they say so.
    asked: HashMap<(Type, Constraint), Span>,
    /// The module `std/sql`, if it is there, and two of its traits.
    sql: Option<usize>,
    row: Option<Type>,
    column: Option<Type>,
    /// The trait that a declared type has if it says that it is `Sortable`. This is in `std/lists`.
    ordered: Option<Type>,
    /// The module `std/vectors`, if the program needs it.
    pub vectors: Option<usize>,
    /// The module for raw memory, if the program has it.
    pub raw: Option<usize>,
    /// The one for programs without a system.
    pub bare: Option<usize>,
    /// The module `godot`, if the program has it, and its trait for scripts.
    pub godot: Option<usize>,
    pub script: Option<Type>,
    /// What the type parameters around the current code stand for.
    pub scope: HashMap<String, Type>,
    /// The type `Json`, if it was used before.
    json: Option<Type>,
    file_error: Option<Type>,
    /// Finds generic types that were used before.
    instances: HashMap<(Generic, Vec<Type>), Type>,
    generics: HashMap<Type, Instance>,
    /// Generic types whose declaration has an error that was reported.
    broken: HashSet<Generic>,
    measured: HashMap<Type, Size>,
    /// How each declared struct with a `Layout` is kept in memory. Nothing if that cannot be.
    memories: HashMap<StructId, Option<Memory>>,
    pub sizes: Sizes<'a>,
    /// False while declarations are being read and sizes are not known yet.
    declared: bool,
    settling: bool,
    /// What is left to do for new types, and where each was written.
    unfilled: Vec<(Type, Span)>,
    unmeasured: Vec<(Type, Span)>,
    unchecked: Vec<Requirement>,
}

/// Where a struct, enum or trait is declared.
struct Home {
    module: usize,
    name: Ident,
    public: bool,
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

/// What the types in a generic type have to be able to do.
enum Requirement {
    /// This is the key of a Map.
    Key(Type, Span),
    /// This is what a Channel carries.
    Carried(Type, Span),
    /// These are the elements of an Array.
    Item(Type, Span),
    /// A Pointer refers to this.
    Behind(Type, Span),
    /// These take the place of the parameters of a declared type.
    Args(Generic, Vec<Type>, Span),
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
    pub fn declare(program: &'a Program, diags: &mut Vec<Diagnostic>) -> Self {
        let modules = || program.modules.iter().enumerate();
        let structs =
            modules().flat_map(|(m, module)| module.file.structs.iter().map(move |s| (m, s)));
        let structs: Vec<(usize, &ast::Struct)> = structs.collect();
        let enums = modules().flat_map(|(m, module)| module.file.enums.iter().map(move |e| (m, e)));
        let enums: Vec<(usize, &ast::Enum)> = enums.collect();

        let traits =
            modules().flat_map(|(m, module)| module.file.traits.iter().map(move |t| (m, t)));
        let traits: Vec<(usize, &ast::Trait)> = traits.collect();

        let struct_names = structs.iter().enumerate();
        let struct_names = struct_names
            .map(|(id, &(module, decl))| (module, &decl.name, decl.public, Type::Struct(id)));
        let enum_names = enums.iter().enumerate();
        let enum_names = enum_names
            .map(|(id, &(module, decl))| (module, &decl.name, decl.public, Type::Enum(id)));
        let trait_names = traits.iter().enumerate();
        let trait_names = trait_names
            .map(|(id, &(module, decl))| (module, &decl.name, decl.public, Type::Trait(id)));
        let mut declarations: Vec<(usize, &Ident, bool, Type)> =
            struct_names.chain(enum_names).chain(trait_names).collect();
        declarations.sort_by_key(|(_, name, ..)| name.span.start);

        let sql = program.std_module(STD_SQL);
        let mut ids: HashMap<(usize, &str), Type> = HashMap::new();
        let mut homes: HashMap<Type, Home> = HashMap::new();
        for &(module, name, public, ty) in &declarations {
            let key = (module, name.name.as_str());
            let constraint = Constraint::ALL.iter().any(|(known, _)| *known == name.name);
            if is_builtin(&name.name) && Some(module) != sql {
                diags.push(builtin_name(name));
            } else if constraint && matches!(ty, Type::Trait(_)) {
                let message = format!("`{}` is a built-in constraint", name.name);
                diags.push(Diagnostic::new(
                    "E0301",
                    name.span,
                    message,
                    "choose another name",
                ));
            } else if let Some(first) = ids.get(&key) {
                diags.push(
                    Diagnostic::new(
                        "E0301",
                        name.span,
                        format!("type `{}` is defined twice", name.name),
                        "second definition",
                    )
                    .note(homes[first].name.span, "first definition"),
                );
            } else {
                ids.insert(key, ty);
            }
            let name = name.clone();
            let home = Home {
                module,
                name,
                public,
            };
            homes.insert(ty, home);
        }

        let imports = modules().map(|(m, module)| {
            let mut names: HashMap<&str, usize> = HashMap::new();
            let mut spans: HashMap<&str, Span> = HashMap::new();
            for (import, &target) in module.file.imports.iter().zip(&module.imports) {
                let name = &import.name;
                let first = spans.get(name.name.as_str()).copied();
                let first = first.or_else(|| {
                    let ty = ids.get(&(m, name.name.as_str()))?;
                    Some(homes[ty].name.span)
                });
                if let Some(first) = first {
                    diags.push(name_taken(name, first));
                    continue;
                }
                spans.insert(&name.name, name.span);
                names.insert(&name.name, target);
            }
            names
        });
        let imports = imports.collect();

        let in_sql = |name| ids.get(&(sql?, name)).copied();
        let (row, column) = (in_sql("Row"), in_sql("Column"));
        let lists = program.std_module(STD_LISTS);
        let ordered = lists.and_then(|lists| ids.get(&(lists, "Ordered")).copied());
        let godot = program.std_module(GODOT);
        let script = godot.and_then(|godot| ids.get(&(godot, "Script")).copied());
        let mut types = Types {
            ids,
            homes,
            imports,
            paths: program.modules.iter().map(|m| m.path.as_str()).collect(),
            module: 0,
            structs: Vec::new(),
            enums: Vec::new(),
            lists: Vec::new(),
            arrays: Vec::new(),
            maps: Vec::new(),
            tasks: Vec::new(),
            channels: Vec::new(),
            pointers: Vec::new(),
            functions: Vec::new(),
            modes: Vec::new(),
            params: Vec::new(),
            own_params: HashMap::new(),
            traits: traits.len(),
            implemented: HashMap::new(),
            requires: HashMap::new(),
            selves: Vec::new(),
            with_text: HashSet::new(),
            asked: HashMap::new(),
            sql,
            row,
            column,
            ordered,
            vectors: program.std_module(STD_VECTORS),
            raw: program.std_module(STD_RAW),
            bare: program.std_module(STD_BARE),
            godot,
            script,
            scope: HashMap::new(),
            json: None,
            file_error: None,
            instances: HashMap::new(),
            generics: HashMap::new(),
            broken: HashSet::new(),
            measured: HashMap::new(),
            memories: HashMap::new(),
            sizes: Sizes::new(program),
            declared: false,
            settling: false,
            unfilled: Vec::new(),
            unmeasured: Vec::new(),
            unchecked: Vec::new(),
        };
        // All names are entered before anything is looked up. That also gives
        // the declared types the first ids, as more are added on the way.
        for (id, &(module, decl)) in structs.iter().enumerate() {
            types.module = module;
            types.own(Type::Struct(id), &decl.type_params, diags);
            types.note_text(Type::Struct(id), &decl.funcs);
            types.structs.push(Struct {
                fields: Vec::new(),
                plain: false,
                in_c: decl.in_c,
            });
        }
        for (id, &(module, decl)) in enums.iter().enumerate() {
            types.module = module;
            types.own(Type::Enum(id), &decl.type_params, diags);
            types.note_text(Type::Enum(id), &decl.funcs);
            types.enums.push(Enum {
                kind: EnumKind::Declared,
                variants: Vec::new(),
                moves: false,
            });
        }
        for (id, &(module, decl)) in traits.iter().enumerate() {
            types.module = module;
            types.own(Type::Trait(id), &decl.type_params, diags);
        }
        // Then what traits require, what parameters ask for, and which types have
        // it, as each of these needs the one before.
        for (id, &(module, decl)) in traits.iter().enumerate() {
            types.module = module;
            types.require(Type::Trait(id), decl, diags);
        }
        types.check_required(&traits, diags);
        for (id, &(module, decl)) in structs.iter().enumerate() {
            let ty = Type::Struct(id);
            types.own_traits(module, ty, &decl.type_params, &decl.name, diags);
            types.implement(ty, &decl.traits, &decl.name, &traits, diags);
            let mut asked = [Constraint::Plain, Constraint::Layout].into_iter();
            types.structs[id].plain = asked.any(|asked| types.asks_for(ty, asked).is_some());
        }
        for (id, &(module, decl)) in enums.iter().enumerate() {
            let ty = Type::Enum(id);
            types.own_traits(module, ty, &decl.type_params, &decl.name, diags);
            types.implement(ty, &decl.traits, &decl.name, &traits, diags);
        }
        for (id, &(module, decl)) in traits.iter().enumerate() {
            types.own_traits(
                module,
                Type::Trait(id),
                &decl.type_params,
                &decl.name,
                diags,
            );
        }
        for (id, &(module, decl)) in structs.iter().enumerate() {
            types.module = module;
            types.enter(Type::Struct(id));
            let fields = types.fields(decl, diags);
            let used: Vec<Type> = fields.iter().map(|field| field.ty).collect();
            types.check_used(&decl.type_params, &used, "field", diags);
            types.structs[id].fields = fields;
            if decl.public {
                for field in decl.fields.iter().filter(|field| !field.private) {
                    let before = diags.len();
                    types.check_exposed(&field.ty, &decl.name, diags);
                    for help in diags[before..].iter_mut().filter_map(|d| d.help.as_mut()) {
                        help.push_str(", or mark the field with `private`");
                    }
                }
            }
        }
        for (id, &(module, decl)) in enums.iter().enumerate() {
            types.module = module;
            types.enter(Type::Enum(id));
            let variants = types.variants(decl, diags);
            let used: Vec<Type> = variants.iter().flat_map(|v| v.payload.clone()).collect();
            types.check_used(&decl.type_params, &used, "variant", diags);
            types.check_from(decl, &variants, diags);
            types.enums[id].variants = variants;
            if decl.public {
                for ty in decl.variants.iter().flat_map(|variant| &variant.payload) {
                    types.check_exposed(ty, &decl.name, diags);
                }
            }
        }
        types.scope.clear();
        types.declared = true;
        types.fill(diags);
        // Generic ones go first. If there is something wrong with one, that is
        // not reported again for each of its versions.
        declarations.sort_by_key(|(.., ty)| !types.own_params.contains_key(ty));
        for (module, name, _, ty) in declarations {
            if let Type::Trait(_) = ty {
                continue;
            }
            types.module = module;
            if !types.measure(ty, name.span, 1, diags)
                && let Some(instance) = types.generics.get(&ty)
            {
                types.broken.insert(instance.generic);
            }
        }
        types.settle(diags);
        types.lay_out(structs.len());
        for (id, &(module, decl)) in structs.iter().enumerate() {
            types.module = module;
            // What has a layout is `Plain` as well.
            match types.asks_for(Type::Struct(id), Constraint::Layout) {
                Some(_) => types.check_layout(id, decl, diags),
                None => types.check_plain(id, decl, diags),
            }
        }
        types
    }

    /// Checks that everything in a struct that is `Plain` is like that too.
    fn check_plain(&self, id: StructId, decl: &ast::Struct, diags: &mut Vec<Diagnostic>) {
        let Some(asked) = self.asks_for(Type::Struct(id), Constraint::Plain) else {
            return;
        };
        for (field, written) in self.structs[id].fields.iter().zip(&decl.fields) {
            if self.allows(field.ty, Constraint::Plain) {
                continue;
            }
            let message = format!(
                "`{}` cannot be `Plain` because of its field `{}`",
                decl.name.name, field.name
            );
            let label = format!("{} is not `Plain`", self.name(field.ty));
            diags.push(
                Diagnostic::new("E0359", written.ty.span, message, label)
                    .note(asked, "asked for here")
                    .help(self.plain_help(field.ty)),
            );
        }
    }

    /// What is in a struct, or in one inside it, that cannot be a key.
    fn no_key_in(&self, ty: Type) -> Option<Type> {
        let mut seen = vec![ty];
        let mut next = 0;
        while let Some(&ty) = seen.get(next) {
            next += 1;
            for part in self.parts(ty) {
                let is_plain = matches!(part, Type::Struct(id) if self.structs[id].plain);
                if !is_plain && !self.allows(part, Constraint::Key) {
                    return Some(part);
                }
                // One that contains itself is wrong, but that is reported elsewhere.
                if is_plain && !seen.contains(&part) {
                    seen.push(part);
                }
            }
        }
        None
    }

    /// What to do about a type that cannot be the key of a Map.
    fn key_help(&self, ty: Type) -> String {
        match ty {
            Type::Struct(_) if self.is_declared_here(ty) => match self.no_key_in(ty) {
                None => format!("give it this trait: `struct {}: Plain`", self.base_name(ty)),
                Some(part) => format!(
                    "a `Plain` struct can be one if everything in it can; {} cannot",
                    self.name(part)
                ),
            },
            _ => "keys can be Int, Bool, String, Date, Time, Duration, an enum without values, or \
                  a `Plain` struct of these"
                .to_string(),
        }
    }

    /// Whether a struct in the source of this program only has to say that it is `Plain`.
    pub fn could_be_plain(&self, ty: Type) -> bool {
        let mut parts = self.parts(ty).into_iter();
        self.is_declared_here(ty) && parts.all(|part| self.allows(part, Constraint::Plain))
    }

    /// What to do about a type that has to be `Plain`.
    pub fn plain_help(&self, ty: Type) -> String {
        if let Some(help) = self.constraint_help(ty, Constraint::Plain) {
            return help;
        }
        match ty {
            Type::Struct(_) if self.is_declared_here(ty) => match self.could_be_plain(ty) {
                true => format!("give it this trait: `struct {}: Plain`", self.base_name(ty)),
                false => "a struct can only be `Plain` if all its fields are".to_string(),
            },
            Type::Enum(_) => "of the enums, only those without values are `Plain`".to_string(),
            Type::Array(id) => self.plain_help(self.arrays[id].item),
            _ => {
                "numbers, Bool, String, Bytes, dates, times and enums without values are `Plain`, \
                  and so are structs that say so, and arrays of all these"
                    .to_string()
            }
        }
    }

    /// Enters the parameters of a declared type.
    fn own(&mut self, ty: Type, params: &[ast::TypeParam], diags: &mut Vec<Diagnostic>) {
        if params.is_empty() {
            return;
        }
        let own = self.declare_params(params, diags);
        let args: Vec<Type> = own.iter().map(|&id| Type::Param(id)).collect();
        let generic = match ty {
            Type::Struct(id) => Generic::Struct(id),
            Type::Enum(id) => Generic::Enum(id),
            Type::Trait(id) => Generic::Trait(id),
            _ => unreachable!("only structs, enums and traits are declared"),
        };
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
    }

    fn note_text(&mut self, ty: Type, funcs: &[ast::Func]) {
        if funcs.iter().any(|func| func.name.name == TO_STRING) {
            self.with_text.insert(ty);
        }
    }

    /// Notes the traits that the parameters of a declared type ask for, and enters
    /// these parameters.
    fn own_traits(
        &mut self,
        module: usize,
        ty: Type,
        params: &[ast::TypeParam],
        name: &Ident,
        diags: &mut Vec<Diagnostic>,
    ) {
        self.module = module;
        self.enter(ty);
        let own = self.own_params(ty).to_vec();
        let by = self.is_public(ty).then_some(name);
        self.param_traits(params, &own, by, diags);
    }

    /// The declared struct, enum or trait that a type is, without what is in its
    /// parameters. There is none for built-in types.
    pub fn declared_type(&self, ty: Type) -> Option<Type> {
        match (self.generics.get(&ty).map(|instance| instance.generic), ty) {
            (Some(Generic::Struct(id)), _) => Some(Type::Struct(id)),
            (Some(Generic::Enum(id)), _) => Some(Type::Enum(id)),
            (Some(Generic::Trait(id)), _) => Some(Type::Trait(id)),
            (None, Type::Struct(_) | Type::Enum(_) | Type::Trait(_))
                if self.known_enum(ty).is_none() =>
            {
                Some(ty)
            }
            _ => None,
        }
    }

    /// What the parameters of a type stand for in one version of it.
    pub fn given(&self, ty: Type) -> Found {
        let declared = self.declared_type(ty).unwrap_or(ty);
        Found {
            params: self.own_params(declared).to_vec(),
            types: self.args(ty).iter().copied().map(Some).collect(),
        }
    }

    /// Whether a declared type has a field or variant with this name.
    pub fn member_named(&self, declared: Type, name: &str) -> Option<&'static str> {
        match declared {
            Type::Struct(id) => {
                let mut fields = self.structs[id].fields.iter();
                fields.any(|f| f.name == name).then_some("field")
            }
            Type::Enum(id) => {
                let mut variants = self.enums[id].variants.iter();
                variants.any(|v| v.name == name).then_some("variant")
            }
            _ => None,
        }
    }

    /// The types that a generic type was given.
    pub fn args(&self, ty: Type) -> &[Type] {
        self.generics
            .get(&ty)
            .map_or(&[], |instance| &instance.args)
    }

    /// How many types there are of each kind that is made from others.
    pub fn counts(&self) -> [usize; 9] {
        [
            self.structs.len(),
            self.enums.len(),
            self.lists.len(),
            self.arrays.len(),
            self.maps.len(),
            self.tasks.len(),
            self.channels.len(),
            self.pointers.len(),
            self.functions.len(),
        ]
    }

    /// Takes out what was added since then. Nothing may still use these types.
    pub fn forget(&mut self, since: [usize; 9]) {
        let [
            structs,
            enums,
            lists,
            arrays,
            maps,
            tasks,
            channels,
            pointers,
            functions,
        ] = since;
        self.structs.truncate(structs);
        self.enums.truncate(enums);
        self.lists.truncate(lists);
        self.arrays.truncate(arrays);
        self.maps.truncate(maps);
        self.tasks.truncate(tasks);
        self.channels.truncate(channels);
        self.pointers.truncate(pointers);
        self.functions.truncate(functions);
    }

    /// The module that a struct or enum is declared in.
    pub fn home(&self, ty: Type) -> Option<usize> {
        Some(self.homes.get(&self.declared_type(ty)?)?.module)
    }

    /// Where the first two declared types that differ in `a` and `b` are.
    pub fn apart(&self, a: Type, b: Type) -> Option<(Span, Span)> {
        if let (Some(a), Some(b)) = (self.declared_type(a), self.declared_type(b))
            && a != b
        {
            return Some((self.homes[&a].name.span, self.homes[&b].name.span));
        }
        let (a, b) = (self.generics.get(&a)?, self.generics.get(&b)?);
        let mut args = a.args.iter().zip(&b.args);
        args.find_map(|(&a, &b)| self.apart(a, b))
    }

    /// True if the current module can use this field of a struct.
    pub fn can_use(&self, ty: Type, field: &Field) -> bool {
        field.private.is_none() || self.home(ty) == Some(self.module)
    }

    /// Whether other modules can use a declared type.
    pub fn is_public(&self, declared: Type) -> bool {
        self.homes[&declared].public
    }

    /// Makes the names of a declared type's parameters known.
    fn enter(&mut self, ty: Type) {
        let params = self.own_params(ty).to_vec();
        self.enter_params(&params);
    }

    pub fn enter_params(&mut self, params: &[ParamId]) {
        let args: Vec<Type> = params.iter().map(|&id| Type::Param(id)).collect();
        self.enter_args(params, &args);
    }

    /// The same, where the parameters stand for certain types.
    pub fn enter_args(&mut self, params: &[ParamId], args: &[Type]) {
        let all = params.iter().zip(args);
        // The type that has a trait has no name in the source.
        let named = all.filter(|&(&id, _)| !self.is_self(id));
        self.scope = named
            .map(|(&id, &ty)| (self.params[id].name.clone(), ty))
            .collect();
    }

    /// The parameters of a declared struct, enum or trait.
    pub fn own_params(&self, ty: Type) -> &[ParamId] {
        self.own_params.get(&ty).map_or(&[], Vec::as_slice)
    }

    /// Adds type parameters. The traits they ask for can name any of them, so
    /// `param_traits` looks at those afterwards.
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
            } else if self.declared(&name.name).is_some() {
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
            let constraints = param.constraints.iter();
            let constraints = constraints.filter_map(|wanted| self.constraint(wanted));
            let constraints = constraints.collect();
            ids.push(self.params.len());
            self.params.push(Param {
                name: name.name.clone(),
                constraints,
                traits: Vec::new(),
                written: 0,
                implied: Vec::new(),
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
            if self.is_unused(name, types) {
                diags.push(Diagnostic::new(
                    "E0335",
                    name.span,
                    format!("type `{}` is not used", name.name),
                    format!("not in the type of any {place}"),
                ));
            }
        }
    }

    /// The name of a parameter that is in none of these types, if there is one.
    /// They have to be in scope.
    pub fn unused<'p>(&self, params: &'p [ast::TypeParam], types: &[Type]) -> Option<&'p str> {
        let unused = params.iter().find(|p| self.is_unused(&p.name, types));
        unused.map(|param| param.name.name.as_str())
    }

    fn is_unused(&self, param: &Ident, types: &[Type]) -> bool {
        // A name of a built-in type means that type, which was reported.
        if is_builtin(&param.name) || types.contains(&Type::Error) {
            return false;
        }
        let all = self.scope.values().filter_map(|&ty| match ty {
            Type::Param(id) => Some(id),
            _ => None,
        });
        let settled = self.settled_by(&all.collect::<Vec<_>>(), types);
        !settled
            .iter()
            .any(|&id| Type::Param(id) == self.scope[&param.name])
    }

    pub fn mentions(&self, ty: Type, wanted: Type) -> bool {
        ty == wanted
            || self.generics.get(&ty).is_some_and(|instance| {
                let mut args = instance.args.iter();
                args.any(|&arg| self.mentions(arg, wanted))
            })
    }

    fn fields(&mut self, decl: &ast::Struct, diags: &mut Vec<Diagnostic>) -> Vec<Field> {
        if decl.in_c {
            return Vec::new();
        }
        let names = decl.fields.iter().map(|field| &field.name);
        check_members("struct", "field", &decl.name, names, &decl.funcs, diags);
        decl.fields
            .iter()
            .map(|field| Field {
                name: field.name.name.clone(),
                private: field.private.then_some(field.name.span),
                ty: self.resolve(&field.ty, diags),
            })
            .collect()
    }

    fn variants(&mut self, decl: &ast::Enum, diags: &mut Vec<Diagnostic>) -> Vec<Variant> {
        let names = decl.variants.iter().map(|variant| &variant.name);
        check_members("enum", "variant", &decl.name, names, &decl.funcs, diags);
        decl.variants
            .iter()
            .map(|variant| Variant {
                name: variant.name.name.clone(),
                payload: variant
                    .payload
                    .iter()
                    .map(|ty| self.resolve(ty, diags))
                    .collect(),
                from: variant.from.is_some(),
            })
            .collect()
    }

    /// Checks that it is always clear what `?` makes out of an error.
    fn check_from(&self, decl: &ast::Enum, variants: &[Variant], diags: &mut Vec<Diagnostic>) {
        let mut earlier: Vec<(Type, Span)> = Vec::new();
        for (written, variant) in decl.variants.iter().zip(variants) {
            let Some(from) = written.from else { continue };
            let &[ty] = &variant.payload[..] else {
                let message = format!("`{}` has more in it than the error", variant.name);
                let label = "with `from`, there can only be one value";
                diags.push(
                    Diagnostic::new("E0356", from, message, label)
                        .help("leave out `from`, and make this variant with `match`"),
                );
                continue;
            };
            let span = from.to(written.payload[0].span);
            let same = earlier
                .iter()
                .find(|&&(other, _)| self.can_be_same(ty, other));
            if let Some(&(other, first)) = same {
                let message = match ty == other {
                    true => format!("`?` could make two variants out of {}", self.name(ty)),
                    false => format!(
                        "{} and {} can be the same type",
                        self.name(other),
                        self.name(ty)
                    ),
                };
                diags.push(
                    Diagnostic::new("E0357", span, message, "the second one")
                        .note(first, "the first one")
                        .help("leave out `from` in one of them, and make that one with `match`"),
                );
            }
            earlier.push((ty, span));
        }
    }

    /// Whether two types are the same for some choice of the parameters in them.
    fn can_be_same(&self, a: Type, b: Type) -> bool {
        if a == b || matches!(a, Type::Param(_)) || matches!(b, Type::Param(_)) {
            // What is wrong with a type has been reported.
            return a != Type::Error;
        }
        let (Some(a), Some(b)) = (self.generics.get(&a), self.generics.get(&b)) else {
            return false;
        };
        let mut args = a.args.iter().zip(&b.args);
        a.generic == b.generic && args.all(|(&a, &b)| self.can_be_same(a, b))
    }

    /// The struct, enum or trait with this name in the current module, or in the one for
    /// databases if the name is for that. Every module also knows the vectors.
    pub fn declared(&self, name: &str) -> Option<Type> {
        let hidden = name.strip_prefix(HIDDEN);
        let hidden = hidden.and_then(|name| name.strip_prefix("sql."));
        let (module, name) = match hidden {
            Some(name) => (self.sql?, name),
            None if name == SQL => (self.sql?, name),
            None => (self.module, name),
        };
        let found = self.ids.get(&(module, name)).copied();
        let found = found.or_else(|| self.vector_type(name));
        // In `std/godot.cns`, its classes need no `godot.` in front of them.
        found.or_else(|| self.godot_type(module, name))
    }

    /// The type with this name in `std/vectors`.
    pub fn vector_type(&self, name: &str) -> Option<Type> {
        let mut all = VECTORS.iter();
        let (name, _) = all.find(|(vector, _)| *vector == name)?;
        self.ids.get(&(self.vectors?, *name)).copied()
    }

    /// How many Floats this type has, if it is one of those in `std/vectors`.
    pub fn vector(&self, ty: Type) -> Option<usize> {
        let mut all = VECTORS.iter();
        let (_, size) = all.find(|(name, _)| self.vector_type(name) == Some(ty))?;
        Some(*size)
    }

    /// The type of `sql"..."`, if the program has one.
    pub fn query(&self) -> Option<Type> {
        self.ids.get(&(self.sql?, SQL)).copied()
    }

    pub fn declared_names(&self) -> impl Iterator<Item = &'a str> + '_ {
        let ids = self.ids.keys();
        ids.filter(|(module, _)| *module == self.module)
            .map(|&(_, name)| name)
    }

    /// The module that is imported under this name.
    pub fn imported(&self, name: &str) -> Option<usize> {
        self.imports[self.module].get(name).copied()
    }

    /// Where a module is, such as `shop/orders`.
    pub fn path(&self, module: usize) -> &'a str {
        self.paths[module]
    }

    /// The struct or enum that a path means, if there is one that may be used.
    pub fn at_path(&self, path: &Path) -> Option<Type> {
        let Some(module) = &path.module else {
            return self.declared(&path.name.name);
        };
        let module = self.imported(&module.name)?;
        match &path.class {
            Some(class) => self.numbers_in(module, &class.name, &path.name.name),
            None => self.public_type(module, &path.name.name),
        }
    }

    /// The struct or enum in another module, if it may be used.
    pub fn public_type(&self, module: usize, name: &str) -> Option<Type> {
        let Some(&ty) = self.ids.get(&(module, name)) else {
            return self.godot_type(module, name);
        };
        self.homes[&ty].public.then_some(ty)
    }

    /// Says why `at_path` found nothing in another module.
    fn not_at_path(&self, module: &Ident, path: &Path) -> Diagnostic {
        let name = &path.name;
        let Some(index) = self.imported(&module.name) else {
            return self.unknown_module(module);
        };
        if let Some(class) = &path.class {
            return self.no_numbers_in(index, path, class);
        }
        if let Some(diag) = self.private_type(index, name) {
            return diag;
        }
        if let Some(diag) = self.refused_class(index, module, name) {
            return diag;
        }
        let message = format!("module `{}` has no type `{}`", module.name, name.name);
        let mut diag = Diagnostic::new("E0304", name.span, message, "not a type");
        if let Some(similar) = closest(&name.name, self.public_types(index)) {
            diag = diag.help(format!("did you mean `{}.{similar}`?", module.name));
        }
        diag
    }

    /// The error for a struct value with a name that is not a struct.
    pub fn unknown_struct(&self, path: &Path) -> Diagnostic {
        if let Some(module) = &path.module
            && self.at_path(path).is_none()
        {
            return self.not_at_path(module, path);
        }
        if let Some(Type::Object(class)) = self.at_path(path) {
            return self.class_as_struct(path, class);
        }
        if let Some(Type::Named(_) | Type::Rid) = self.at_path(path) {
            let message = format!("`{path}` is a type of Godot, not a struct");
            return Diagnostic::new("E0304", path.span(), message, "has no fields");
        }
        let mut diag = Diagnostic::new(
            "E0304",
            path.span(),
            format!("unknown struct `{path}`"),
            "not defined",
        );
        if path.module.is_none()
            && let Some(similar) = closest(&path.name.name, self.declared_names())
        {
            diag = diag.help(format!("did you mean `{similar}`?"));
        }
        diag
    }

    /// The error for using a type of another module, if there is one with this
    /// name that is private.
    pub fn private_type(&self, module: usize, name: &Ident) -> Option<Diagnostic> {
        let ty = self.ids.get(&(module, name.name.as_str()))?;
        let home = &self.homes[ty];
        (!home.public).then(|| private(name, self.path(module), keyword(*ty), home.name.span))
    }

    pub fn public_types(&self, module: usize) -> impl Iterator<Item = &'a str> + '_ {
        let ids = self.ids.iter();
        let ids = ids.filter(move |((m, _), ty)| *m == module && self.homes[ty].public);
        let classes = self.godot_types(module).map(|name| -> &'a str { name });
        ids.map(|(&(_, name), _)| name).chain(classes)
    }

    pub fn unknown_module(&self, name: &Ident) -> Diagnostic {
        let known = self.imports[self.module].keys().copied();
        let help = match closest(&name.name, known) {
            Some(similar) => format!("did you mean `{similar}`?"),
            None => format!("import it at the top of the file: `import {}`", name.name),
        };
        Diagnostic::new(
            "E0337",
            name.span,
            format!("unknown module `{}`", name.name),
            "not imported",
        )
        .help(help)
    }

    /// Reports private types in something that other modules can use.
    pub fn check_exposed(&self, ty: &TypeExpr, by: &Ident, diags: &mut Vec<Diagnostic>) {
        for arg in &ty.args {
            self.check_exposed(arg, by, diags);
        }
        let name = &ty.name.name.name;
        // Only functions that the compiler writes have such types, as those for rows. Nobody else can call them.
        let is_ours = name.starts_with('%');
        if ty.name.module.is_some() || is_ours || self.scope.contains_key(name) {
            return;
        }
        let Some(found) = self.declared(name) else {
            return;
        };
        // What Godot has is in no file.
        let home = self.homes.get(&found);
        if let Some(home) = home.filter(|home| !home.public) {
            diags.push(
                Diagnostic::new(
                    "E0339",
                    ty.name.span(),
                    format!("`{}` is `pub`, but `{name}` is private", by.name),
                    "other modules cannot use this type",
                )
                .note(home.name.span, "not declared with `pub`")
                .help(format!("write `pub {} {name}`", keyword(found))),
            );
        }
    }

    /// The same for a value whose type is not written there.
    pub fn check_shared(&self, ty: Type, by: &Ident, diags: &mut Vec<Diagnostic>) {
        let home = self.declared_type(ty).and_then(|ty| self.homes.get(&ty));
        let Some(home) = home.filter(|home| !home.public) else {
            return;
        };
        let name = &home.name.name;
        let message = format!("`{}` is `pub`, but `{name}` is private", by.name);
        let label = "other modules cannot use its type";
        diags.push(
            Diagnostic::new("E0339", by.span, message, label)
                .note(home.name.span, "not declared with `pub`")
                .help(format!("write `pub {} {name}`", keyword(ty))),
        );
    }

    /// Where the type with this name is declared in the current module.
    pub fn declared_at(&self, name: &str) -> Option<Span> {
        let ty = self.declared(name)?;
        self.homes.get(&ty).map(|home| home.name.span)
    }

    /// The type that is written here.
    pub fn resolve(&mut self, ty: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Type {
        let found = self.resolve_any(ty, diags);
        if let Type::Trait(_) = found {
            let name = self.name(found);
            diags.push(
                Diagnostic::new(
                    "E0343",
                    ty.span,
                    format!("`{name}` is a trait, not a type"),
                    "values cannot have this type",
                )
                .help(format!(
                    "to take any type with this trait, use a type parameter: \
                     `fn name<T: {name}>(value: T)`"
                )),
            );
            return Type::Error;
        }
        self.check_known(found, ty.span, diags)
    }

    /// The type or trait that is written here. This can also be one that only C knows.
    pub fn resolve_any(&mut self, ty: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Type {
        let name = ty.name.to_string();
        let name = name.as_str();
        if ty.number.is_some() {
            let message = format!("`{name}` is a number, not a type");
            diags.push(
                Diagnostic::new("E0304", ty.span, message, "not a type")
                    .help("only an Array has a size, which comes last, as in `Array<Int, 80>`"),
            );
            return Type::Error;
        }
        if name == ARRAY {
            return self.array_type(ty, diags);
        }
        if name == POINTER && self.declared(name).is_none() && !self.scope.contains_key(name) {
            return self.pointer_type(ty, diags);
        }
        let mut args: Vec<Type> = ty.args.iter().map(|arg| self.resolve(arg, diags)).collect();

        if let Some(modes) = &ty.func {
            let ret = match args.len() > modes.len() {
                true => args.pop().unwrap_or(Type::Error),
                false => Type::Unit,
            };
            let params = modes.iter().copied().zip(args).collect();
            return self.function(params, ret, ty.span, diags);
        }
        if let Some(module) = &ty.name.module
            && self.at_path(&ty.name).is_none()
        {
            diags.push(self.not_at_path(module, &ty.name));
            return Type::Error;
        }
        if Some(self.module) == self.sql
            && let Some((_, link)) = LINKS.iter().find(|(known, _)| *known == name)
        {
            return *link;
        }
        let builtin = GENERICS.iter().find(|(known, ..)| *known == name);
        let primitive = PRIMITIVES.iter().find(|(known, _)| *known == name);
        let known = self.enum_called(name, ty.span, diags);
        let found = primitive
            .map(|&(_, ty)| ty)
            .or(known)
            .or_else(|| self.scope.get(name).copied())
            .or_else(|| self.at_path(&ty.name));
        let (generic, wanted, example) = match (builtin, found) {
            (Some(&(_, generic, example)), _) => {
                let wanted = match generic {
                    Generic::Option | Generic::List | Generic::Task | Generic::Channel => 1,
                    _ => 2,
                };
                (Some(generic), wanted, example.to_string())
            }
            (None, Some(found)) => match self.own_params(found).len() {
                0 => (None, 0, String::new()),
                wanted => {
                    let generic = self.generics[&found].generic;
                    (Some(generic), wanted, self.name(found))
                }
            },
            (None, None) if name == SELF => {
                let message = "there is no type `Self`";
                diags.push(Diagnostic::new("E0304", ty.name.span(), message, "not a type").help(
                    "write the name of the type; a trait can have a type parameter for it, as in \
                     `trait Ordered<T>`",
                ));
                return Type::Error;
            }
            (None, None) if [FILE, ENV, INPUT].contains(&name) => {
                let message = format!("there are no values of type `{name}`");
                let help = match name {
                    FILE => {
                        "it only has functions, such as `File.read(path)`; what is in a file \
                         is a String"
                    }
                    INPUT => {
                        "it only has the function `Input.line()`, which gives an Option<String>"
                    }
                    _ => {
                        "it only has functions: `Env.get(name)` gives an Option<String>, and \
                         `Env.args()` a List<String>"
                    }
                };
                diags.push(
                    Diagnostic::new("E0304", ty.name.span(), message, "not a type").help(help),
                );
                return Type::Error;
            }
            (None, None) => {
                let names = PRIMITIVES.iter().map(|&(known, _)| known);
                let names = names.chain(GENERICS.iter().map(|&(known, ..)| known));
                let names = names.chain([JSON, FILE_ERROR, SQL]);
                let names = names.chain(VECTORS.iter().map(|&(known, _)| known));
                let other = other_name(name);
                let help = match closest(name, names.chain(self.declared_names())) {
                    _ if let Some(help) = other => help.to_string(),
                    Some(similar) => format!("did you mean `{similar}`?"),
                    None => "define it with `struct` or `enum`; the built-in types are \
                             Int, Float, Decimal, Bool, String, Bytes, Date, Time, \
                             Duration, Vector2, Vector3, Vector4, Json, Sql, FileError, Option, Result, \
                             List, Array, Map, Task and Channel"
                        .to_string(),
                };
                diags.push(
                    Diagnostic::new(
                        "E0304",
                        ty.name.span(),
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
            Some(Generic::Task) if args.is_empty() => self.task(Type::Unit, ty.span, diags),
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

    /// `Array<Int, 80>`
    fn array_type(&mut self, ty: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Type {
        let [item, size] = &ty.args[..] else {
            let message = "`Array` needs a type and a size";
            let label = match ty.args.len() {
                0 => "none given".to_string(),
                1 => "only one of them given".to_string(),
                count => format!("{count} given"),
            };
            let help = "for example `Array<Int, 80>`; a List has any number of elements";
            diags.push(Diagnostic::new("E0304", ty.span, message, label).help(help));
            return Type::Error;
        };
        let item = self.resolve(item, diags);
        match self.size(size, diags) {
            Some(size) => self.array(item, size, ty.span, diags),
            None => Type::Error,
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

    pub fn result(
        &mut self,
        value: Type,
        failure: Type,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Type {
        self.apply(Generic::Result, vec![value, failure], span, diags)
    }

    /// The type of a task that runs a function with this result.
    pub fn task(&mut self, result: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        self.apply(Generic::Task, vec![result], span, diags)
    }

    pub fn pointer(&mut self, item: Type, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        self.apply(Generic::Pointer, vec![item], span, diags)
    }

    /// The type of functions with these parameters and this result.
    pub fn function(
        &mut self,
        params: Vec<(Mode, Type)>,
        ret: Type,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Type {
        let (modes, mut args): (Vec<Mode>, Vec<Type>) = params.into_iter().unzip();
        let known = self.modes.iter().position(|known| *known == modes);
        let modes = known.unwrap_or_else(|| {
            self.modes.push(modes);
            self.modes.len() - 1
        });
        args.push(ret);
        self.apply(Generic::Func(modes), args, span, diags)
    }

    /// True if there can be a Task somewhere in a value of this type.
    pub fn holds_task(&self, ty: Type) -> bool {
        self.compound().holds_task(ty)
    }

    /// Why a value of this type cannot be copied, if that is so.
    pub fn only_one(&self, ty: Type) -> Option<OnlyOne> {
        self.compound().only_one(ty)
    }

    fn compound(&self) -> Compound<'_> {
        Compound {
            structs: &self.structs,
            enums: &self.enums,
            lists: &self.lists,
            arrays: &self.arrays,
            maps: &self.maps,
            tasks: &self.tasks,
            channels: &self.channels,
            has_transactions: self.sql.is_some(),
        }
    }

    /// The built-in enum for JSON.
    pub fn json(&mut self, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        if let Some(json) = self.json {
            return json;
        }
        self.enums.push(Enum {
            kind: EnumKind::Json,
            variants: Vec::new(),
            moves: false,
        });
        let id = self.enums.len() - 1;
        let json = Type::Enum(id);
        self.json = Some(json);
        let list = self.list(json, span, diags);
        let map = self.map(Type::String, json, span, diags);
        // The VM knows these by their position.
        let variants = [
            ("Null", None),
            ("Bool", Some(Type::Bool)),
            ("Number", Some(Type::Decimal)),
            ("String", Some(Type::String)),
            ("Array", Some(list)),
            ("Object", Some(map)),
        ];
        let variants = variants.into_iter();
        let variants =
            variants.map(|(name, payload)| Variant::new(name, payload.into_iter().collect()));
        self.enums[id].variants = variants.collect();
        self.measure(json, span, 1, diags);
        json
    }

    pub fn is_json(&self, ty: Type) -> bool {
        self.json == Some(ty)
    }

    /// Whether `main` can say with this how the program ends: a Result with an exit code.
    pub fn is_exit(&self, ty: Type) -> bool {
        let Type::Enum(id) = ty else {
            return false;
        };
        let Enum { kind, variants, .. } = &self.enums[id];
        *kind == EnumKind::Result && variants[0].payload == [Type::Int]
    }

    /// The built-in enum for what can go wrong with files.
    pub fn file_error(&mut self, span: Span, diags: &mut Vec<Diagnostic>) -> Type {
        if let Some(error) = self.file_error {
            return error;
        }
        // The VM knows these by their position.
        let variants = [
            ("NotFound", None),
            ("NotAllowed", None),
            ("NotText", None),
            ("Failed", Some(Type::String)),
        ];
        let variants = variants.into_iter();
        let variants =
            variants.map(|(name, payload)| Variant::new(name, payload.into_iter().collect()));
        self.enums.push(Enum {
            kind: EnumKind::FileError,
            variants: variants.collect(),
            moves: false,
        });
        let error = Type::Enum(self.enums.len() - 1);
        self.file_error = Some(error);
        self.measure(error, span, 1, diags);
        error
    }

    /// The built-in enum with this name, if there is one.
    pub fn enum_called(
        &mut self,
        name: &str,
        span: Span,
        diags: &mut Vec<Diagnostic>,
    ) -> Option<Type> {
        match name {
            JSON => Some(self.json(span, diags)),
            FILE_ERROR => Some(self.file_error(span, diags)),
            _ => None,
        }
    }

    /// The name of a built-in enum that contains no other types.
    fn known_enum(&self, ty: Type) -> Option<&'static str> {
        match Some(ty) {
            ty if ty == self.json => Some(JSON),
            ty if ty == self.file_error => Some(FILE_ERROR),
            _ => None,
        }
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
        let Some(instance) = self.instance(generic, args, span, diags) else {
            return Type::Error;
        };

        let new_enum = |kind, variants: Vec<(&str, Vec<Type>)>| Enum {
            kind,
            variants: variants
                .into_iter()
                .map(|(name, payload)| Variant::new(name, payload))
                .collect(),
            moves: false,
        };
        let ty = match generic {
            Generic::List => {
                self.lists.push(List {
                    item: args[0],
                    is_open: instance.open,
                });
                Type::List(self.lists.len() - 1)
            }
            Generic::Array(size) => {
                self.arrays.push(Array {
                    item: args[0],
                    size,
                    is_open: instance.open,
                });
                Type::Array(self.arrays.len() - 1)
            }
            Generic::Map => {
                self.maps.push(Map {
                    key: args[0],
                    value: args[1],
                    is_open: instance.open,
                });
                Type::Map(self.maps.len() - 1)
            }
            Generic::Task => {
                self.tasks.push(Task {
                    result: args[0],
                    is_open: instance.open,
                });
                Type::Task(self.tasks.len() - 1)
            }
            Generic::Channel => {
                self.channels.push(Channel {
                    item: args[0],
                    is_open: instance.open,
                });
                Type::Channel(self.channels.len() - 1)
            }
            Generic::Pointer => {
                self.pointers.push(Pointer { item: args[0] });
                Type::Pointer(self.pointers.len() - 1)
            }
            Generic::Func(modes) => {
                let (&ret, params) = args.split_last().expect("there is always a result");
                let modes = self.modes[modes].iter().copied();
                self.functions.push(FuncType {
                    params: modes.zip(params.iter().copied()).collect(),
                    ret,
                    named: Vec::new(),
                });
                Type::Func(self.functions.len() - 1)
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
                    fields: Vec::new(),
                    plain: false,
                    in_c: false,
                });
                Type::Struct(self.structs.len() - 1)
            }
            Generic::Trait(_) => {
                self.traits += 1;
                Type::Trait(self.traits - 1)
            }
        };
        match generic {
            Generic::List | Generic::Task | Generic::Func(_) => {}
            Generic::Map => self.unchecked.push(Requirement::Key(args[0], span)),
            Generic::Channel => self.unchecked.push(Requirement::Carried(args[0], span)),
            Generic::Pointer => self.unchecked.push(Requirement::Behind(args[0], span)),
            Generic::Array(_) => {
                self.unmeasured.push((ty, span));
                self.unchecked.push(Requirement::Item(args[0], span));
            }
            Generic::Option | Generic::Result => self.unmeasured.push((ty, span)),
            Generic::Struct(_) | Generic::Enum(_) => {
                self.unfilled.push((ty, span));
                self.unmeasured.push((ty, span));
                self.unchecked
                    .push(Requirement::Args(generic, args.clone(), span));
            }
            Generic::Trait(_) => {
                self.unchecked
                    .push(Requirement::Args(generic, args.clone(), span));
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
            Generic::Trait(id) => self.own_params(Type::Trait(id)),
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
            let message = format!(
                "this makes a type `{}<...>` that is too large",
                self.base(generic)
            );
            diags.push(Diagnostic::new("E0318", span, message, limit));
        }
        None
    }

    /// Completes new types. Returns false after reporting a problem with them.
    fn settle(&mut self, diags: &mut Vec<Diagnostic>) -> bool {
        let before = diags.len();
        self.settling = true;
        loop {
            self.fill(diags);
            for (ty, span) in std::mem::take(&mut self.unmeasured) {
                self.measure(ty, span, 1, diags);
            }
            let requirements = std::mem::take(&mut self.unchecked);
            if requirements.is_empty() {
                break;
            }
            // Looking at traits can lead to further new types.
            for requirement in requirements {
                self.check_requirement(requirement, diags);
            }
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
                    self.structs[new].plain = self.structs[id].plain;
                    for i in 0..self.structs[id].fields.len() {
                        let field = &self.structs[id].fields[i];
                        let (name, private, ty) = (field.name.clone(), field.private, field.ty);
                        let ty = self.replace(ty, &found, span, diags);
                        self.structs[new].fields.push(Field { name, private, ty });
                    }
                }
                (Type::Enum(new), Generic::Enum(id)) => {
                    for i in 0..self.enums[id].variants.len() {
                        let variant = &self.enums[id].variants[i];
                        let (name, from) = (variant.name.clone(), variant.from);
                        let payload = variant.payload.clone();
                        let payload = payload.into_iter();
                        let payload = payload.map(|ty| self.replace(ty, &found, span, diags));
                        let payload = payload.collect();
                        let variant = Variant {
                            name,
                            payload,
                            from,
                        };
                        self.enums[new].variants.push(variant);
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
            // As with the result of a Task that has none.
            if actual == Type::Unit {
                return;
            }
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
        if let ToJson | FromJson | Row | Column = constraint {
            return self.obstacle(ty, constraint).is_none();
        }
        if constraint == Layout {
            return match ty {
                Type::Error => true,
                Type::Param(id) => self.params[id].allows(Layout),
                Type::Array(id) => self.allows(self.arrays[id].item, Layout),
                _ => self.memory(ty).is_some(),
            };
        }
        match ty {
            Type::Error => true,
            Type::Param(id) => self.params[id].allows(constraint),
            Type::Int | Type::Small(_) => true,
            Type::Float | Type::Float32 | Type::Decimal => constraint != Key,
            Type::Bool => !matches!(constraint, Sortable | Number),
            Type::Bytes => matches!(constraint, Equal | Plain | Key),
            Type::Pointer(_) => matches!(constraint, Equal | Plain),
            Type::Named(_) | Type::Rid => matches!(constraint, Equal | Plain | Key),
            // For the others, somebody has to count who uses them.
            Type::Object(class) => matches!(constraint, Equal | Plain) && !is_counted(class),
            Type::String | Type::Date | Type::Time | Type::Duration => constraint != Number,
            Type::Struct(_) | Type::Enum(_) if constraint == Text => {
                if self.known_enum(ty).is_some() {
                    return true;
                }
                let declared = self.declared_type(ty);
                declared.is_some_and(|declared| self.with_text.contains(&declared))
            }
            // Comparing which variant it is only says everything if there are
            // no values.
            Type::Enum(_) => matches!(constraint, Equal | Plain | Key) && self.parts(ty).is_empty(),
            Type::Struct(id) if self.structs[id].plain => match constraint {
                Equal | Plain => true,
                // Some of what can be compared is no key, such as a Float.
                Key => self.no_key_in(ty).is_none(),
                _ => false,
            },
            Type::Array(id) if matches!(constraint, Equal | Plain) => {
                self.allows(self.arrays[id].item, constraint)
            }
            _ => false,
        }
    }

    /// If `ty` cannot be turned into JSON, not be read from it, or not be a row or a column: the
    /// type because of which that is so, which can be somewhere inside of `ty`.
    pub fn obstacle(&self, ty: Type, constraint: Constraint) -> Option<Type> {
        let (row, column) = (Constraint::Row, Constraint::Column);
        let allowed = match ty {
            Type::Param(id) => self.params[id].allows(constraint),
            // No database has a type for all of these.
            Type::Small(Whole::UInt64) => ![row, column].contains(&constraint),
            Type::Error
            | Type::Int
            | Type::Small(_)
            | Type::Float
            | Type::Float32
            | Type::Decimal
            | Type::Bool
            | Type::String
            | Type::Date
            | Type::Time => true,
            // JSON only has texts, and there are several ways to write bytes as one.
            Type::Bytes => [row, column].contains(&constraint),
            // For an enum, `sql.Row` means that it can be a column.
            Type::Struct(_) if constraint == column => false,
            Type::List(_) | Type::Map(_) if [row, column].contains(&constraint) => false,
            Type::Array(_) => false,
            Type::List(id) => return self.obstacle(self.lists[id].item, constraint),
            Type::Map(id) if self.maps[id].key == Type::String => {
                return self.obstacle(self.maps[id].value, constraint);
            }
            Type::Enum(id) if self.enums[id].kind == EnumKind::Option => {
                // Not every row can be missing: only the values in it.
                let inner = if constraint == row {
                    column
                } else {
                    constraint
                };
                return self.obstacle(*self.args(ty).first()?, inner);
            }
            _ if self.is_json(ty) => true,
            _ => {
                let asked = if constraint == column {
                    row
                } else {
                    constraint
                };
                let declared = self.declared_type(ty);
                declared.is_some_and(|ty| self.asked.contains_key(&(ty, asked)))
            }
        };
        (!allowed).then_some(ty)
    }

    /// The same for a value in a query. A List stands for several values.
    pub fn query_obstacle(&self, ty: Type) -> Option<Type> {
        match ty {
            _ if Some(ty) == self.query() => None,
            Type::List(id) => self.obstacle(self.lists[id].item, Constraint::Column),
            _ => self.obstacle(ty, Constraint::Column),
        }
    }

    /// Where a declared type says that it has a constraint.
    pub fn asks_for(&self, declared: Type, constraint: Constraint) -> Option<Span> {
        self.asked.get(&(declared, constraint)).copied()
    }

    /// What to do about an `obstacle`.
    pub fn form_help(&self, ty: Type, needed: Constraint) -> String {
        if let Some(help) = self.constraint_help(ty, needed) {
            return help;
        }
        if Some(ty) == self.query() {
            return "a query is not a value; to join several, use `+`".to_string();
        }
        let is_for_sql = matches!(needed, Constraint::Row | Constraint::Column);
        let name = match needed {
            Constraint::ToJson => "ToJson".to_string(),
            Constraint::FromJson => "FromJson".to_string(),
            // Without the import, one that would be right after it.
            _ => self.row.map_or(String::new(), |row| self.name(row)),
        };
        if let Some(declared) = self.declared_type(ty) {
            let path = self.home(declared).map_or("", |home| self.path(home));
            let ty = self.base_name(ty);
            return match (is_std_path(path), declared) {
                (true, _) => {
                    format!("`{ty}` is not made for this; use the parts of it that you need")
                }
                (false, Type::Struct(_)) if needed == Constraint::Column => {
                    "a struct can be a whole row, but not a value in one; use its fields"
                        .to_string()
                }
                (false, _) => format!(
                    "give the type this trait: `{} {ty}: {name}`",
                    keyword(declared)
                ),
            };
        }
        let help = match ty {
            Type::List(_) | Type::Array(_) | Type::Map(_) if is_for_sql => {
                "a column has one value; use a table of its own for these, or a Json"
            }
            Type::Array(_) => {
                "use a List for this, which has one; `.to_list()` makes one of an Array"
            }
            Type::Map(_) => "the keys of an object in JSON are always Strings",
            Type::Duration => {
                "there is no usual form for it; use a number, with a name that says what it \
                 counts, such as `seconds`"
            }
            Type::Bytes => {
                "send them on their own, as `http.bytes` does; or write them as a text, in a way that \
                 whoever reads it knows"
            }
            Type::Task(_) => "get the result first, with `.wait()`",
            Type::Enum(id) if self.enums[id].kind == EnumKind::Result => {
                "get the value first, with `?` or `match`"
            }
            Type::Small(Whole::UInt64) => {
                "a column has no type for this; an Int is enough for nearly everything, and `Int.low(...)` keeps \
                 all bits"
            }
            _ if is_for_sql => {
                return format!(
                    "numbers, Bool, String, Bytes, Date, Time and Json can be there, and enums with \
                     `{name}`"
                );
            }
            _ => {
                return format!(
                    "numbers, Bool, String, Date, Time and Json have one, and so do types with \
                     `{name}`"
                );
            }
        };
        help.to_string()
    }

    /// If `ty` is a parameter: how to say that it needs a constraint.
    pub fn constraint_help(&self, ty: Type, needed: Constraint) -> Option<String> {
        let Type::Param(id) = ty else { return None };
        Some(format!(
            "not every type allows this; to require it, write {}",
            self.requirements(id, Some(needed), None),
        ))
    }

    /// Checks that types can take the place of parameters.
    pub fn check_args(&mut self, found: &Found, span: Span, diags: &mut Vec<Diagnostic>) -> bool {
        let mut fits = true;
        for (&param, ty) in found.params.iter().zip(&found.types) {
            let Some(ty) = *ty else { continue };
            let constraints = self.params[param].constraints.iter();
            let broken = constraints.copied().find(|&c| !self.allows(ty, c));
            if let Some(constraint) = broken {
                diags.push(self.not_allowed(ty, constraint, param, span));
                fits = false;
            }
            // What those require is checked where the type is declared.
            let written = self.params[param].written;
            for wanted in self.params[param].traits.clone().into_iter().take(written) {
                let wanted = self.replace(wanted, found, span, diags);
                fits &= self.check_trait(ty, wanted, param, span, diags);
            }
        }
        fits
    }

    fn check_requirement(&mut self, required: Requirement, diags: &mut Vec<Diagnostic>) {
        let (ty, span) = match required {
            Requirement::Key(ty, span) => (ty, span),
            Requirement::Carried(item, span) => return self.check_carried(item, span, diags),
            Requirement::Behind(item, span) => return self.check_behind(item, span, diags),
            Requirement::Item(item, span) => {
                if let Some(what) = self.only_one(item) {
                    let message = format!("an Array cannot have {} in it", what.name());
                    let label = "it could never be taken out again";
                    diags.push(
                        Diagnostic::new("E0349", span, message, label)
                            .help("use a List, which gives its elements away with `remove`"),
                    );
                }
                return;
            }
            Requirement::Args(generic, args, span) => {
                let found = Found {
                    params: self.declared_params(generic).to_vec(),
                    types: args.into_iter().map(Some).collect(),
                };
                self.check_args(&found, span, diags);
                return;
            }
        };
        if self.allows(ty, Constraint::Key) {
            return;
        }
        let name = self.name(ty);
        let help = self
            .constraint_help(ty, Constraint::Key)
            .unwrap_or_else(|| self.key_help(ty));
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

    /// Checks that a Channel can carry values of type `item`.
    fn check_carried(&mut self, item: Type, span: Span, diags: &mut Vec<Diagnostic>) {
        let all = self.compound();
        if all.holds_task(item) {
            let message = "a Channel cannot carry a Task";
            diags.push(
                Diagnostic::new("E0349", span, message, "a Task has to stay in its scope")
                    .help("wait for the task first, and send the result"),
            );
            return;
        }
        let same = |ty| matches!(ty, Type::Channel(id) if all.channels[id].item == item);
        let generic = self.generics.get(&item).map(|instance| instance.generic);
        if !all.can_hold(item, same) || generic.is_some_and(|g| self.broken.contains(&g)) {
            return;
        }
        // If the declaration of a generic type is wrong, saying it once is enough.
        let declared = generic.filter(|_| self.declared_type(item) == Some(item));
        let name = self.name(item);
        diags.push(
            Diagnostic::new(
                "E0318",
                span,
                format!("a `Channel<{name}>` could end up in itself"),
                format!("{name} can have such a Channel in it"),
            )
            .help(
                "nobody could tell when it is no longer needed; a Channel can only carry \
                 Channels for other types",
            ),
        );
        self.broken.extend(declared);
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
                "that takes a type that works with `==`, such as Int, String, or a struct that is \
                 `Plain`",
            ),
            Constraint::Plain => (
                "Plain",
                "that takes a number, Bool, String, Bytes, Date, Time, Duration, an enum without values, \
                 a struct that says that it is `Plain`, or an Array of these",
            ),
            Constraint::Layout => (
                "Layout",
                "that takes a number, or a struct that says that it has one",
            ),
            Constraint::Key => (
                "Key",
                "that takes Int, Bool, String, Date, Time, Duration, an enum without values, or \
                 a `Plain` struct of these",
            ),
            Constraint::Sortable => (
                "Sortable",
                "that takes a number, String, Date, Time or Duration",
            ),
            Constraint::Number => ("Number", "that takes Int, Float or Decimal"),
            Constraint::Text => (
                "Text",
                "that takes a number, Bool, String, Date, Time, Duration, or a type with a \
                 `to_string` method",
            ),
            Constraint::ToJson => ("ToJson", ""),
            Constraint::FromJson => ("FromJson", ""),
            Constraint::Row | Constraint::Column => ("sql.Row", ""),
        };
        let (name, param) = (self.name(ty), &self.params[param].name);
        let help = match self.obstacle(ty, constraint) {
            Some(obstacle) if help_for_known.is_empty() => self.form_help(obstacle, constraint),
            _ if constraint == Constraint::Layout && !matches!(ty, Type::Param(_)) => {
                self.layout_help(ty)
            }
            _ if constraint == Constraint::Plain && !matches!(ty, Type::Param(_)) => {
                self.plain_help(ty)
            }
            _ if constraint == Constraint::Key && !matches!(ty, Type::Param(_)) => {
                self.key_help(ty)
            }
            _ if constraint == Constraint::Sortable && self.is_ordered(ty) => {
                "here, it has to work with `<`; what the type itself says is only for `sort`"
                    .to_string()
            }
            _ => {
                let help = self.constraint_help(ty, constraint);
                help.unwrap_or(help_for_known.to_string())
            }
        };
        Diagnostic::new(
            "E0334",
            span,
            format!("{name} cannot be used as `{param}`, which has to be `{kind}`"),
            format!("here `{param}` is {name}"),
        )
        .help(help)
    }

    /// A type as the current module would write it.
    pub fn name(&self, ty: Type) -> String {
        if let Type::Func(id) = ty {
            let FuncType { params, ret, .. } = &self.functions[id];
            let params = params.iter().map(|&(mode, ty)| match mode {
                Mode::Read => self.name(ty),
                Mode::Mut => format!("mut {}", self.name(ty)),
                Mode::Take => format!("take {}", self.name(ty)),
            });
            let params: Vec<String> = params.collect();
            let ret = match *ret {
                Type::Unit => String::new(),
                ret => format!(" -> {}", self.name(ret)),
            };
            return format!("fn({}){ret}", params.join(", "));
        }
        if let Some(instance) = self.generics.get(&ty) {
            // The compiler has given it the only type that it can have.
            let is_ordered = self.ordered.is_some() && self.declared_type(ty) == self.ordered;
            if instance.args == [Type::Unit] || is_ordered {
                return self.base(instance.generic);
            }
            let args = instance.args.iter().map(|&arg| self.name(arg));
            let size = match instance.generic {
                Generic::Array(size) => Some(size.to_string()),
                _ => None,
            };
            let args: Vec<String> = args.chain(size).collect();
            return format!("{}<{}>", self.base(instance.generic), args.join(", "));
        }
        if let Some((name, _)) = PRIMITIVES.iter().find(|(_, known)| *known == ty) {
            return name.to_string();
        }
        if let Some(name) = self.known_enum(ty) {
            return name.to_string();
        }
        match ty {
            Type::Param(id) => self.params[id].name.clone(),
            Type::Link => LINKS[0].0.to_string(),
            Type::OwnLink => LINKS[1].0.to_string(),
            Type::Object(class) => self.class_name(class),
            Type::Named(kind) => self.kind_name(kind),
            Type::Rid => self.rid_name(),
            Type::Unit => "nothing".to_string(),
            Type::Error => "unknown".to_string(),
            Type::Struct(_) | Type::Enum(_) | Type::Trait(_) => self.home_name(ty),
            _ => unreachable!("all others are in `PRIMITIVES` or generic"),
        }
    }

    /// The name of a type without the types it was given.
    pub fn base_name(&self, ty: Type) -> String {
        match self.generics.get(&ty) {
            Some(instance) => self.base(instance.generic),
            None => self.name(ty),
        }
    }

    fn base(&self, generic: Generic) -> String {
        match generic {
            Generic::Struct(id) => self.home_name(Type::Struct(id)),
            Generic::Enum(id) => self.home_name(Type::Enum(id)),
            Generic::Trait(id) => self.home_name(Type::Trait(id)),
            Generic::Func(_) => "fn".to_string(),
            Generic::Array(_) => ARRAY.to_string(),
            Generic::Pointer => POINTER.to_string(),
            _ => {
                let builtin = GENERICS.iter().find(|(_, known, _)| *known == generic);
                builtin.map_or(String::new(), |(name, ..)| name.to_string())
            }
        }
    }

    /// Whether a type is declared in the source of this program, and not in the standard library.
    pub fn is_declared_here(&self, ty: Type) -> bool {
        let home = self.declared_type(ty).and_then(|ty| self.homes.get(&ty));
        home.is_some_and(|home| !is_std_path(self.path(home.module)))
    }

    /// The name of a declared type, with its module if that is another one.
    fn home_name(&self, declared: Type) -> String {
        let home = &self.homes[&declared];
        let name = &home.name.name;
        if Some(declared) == self.ordered {
            return "Sortable".to_string();
        }
        // That also goes for vectors, unless this file has a type of its own with the same name.
        if home.module == self.module || self.declared(name) == Some(declared) {
            return name.clone();
        }
        format!("{}.{name}", self.module_name(home.module))
    }

    /// What the current module calls another one, or else the last part of its path.
    pub fn module_name(&self, module: usize) -> &'a str {
        let imports = self.imports[self.module].iter();
        let imports = imports.filter(|&(_, &found)| found == module);
        let name = imports.map(|(&name, _)| name).min();
        let path = self.path(module);
        name.unwrap_or_else(|| path.rsplit('/').next().unwrap_or_default())
    }

    /// True if storing or passing on a value of this type moves it. That goes
    /// for structs, lists, maps, and enums and arrays that contain one of these. Other
    /// values are copied, and so is a database.
    pub fn moves(&self, ty: Type) -> bool {
        match ty {
            Type::Struct(id) => self.structs[id].moves(),
            Type::List(_) | Type::Map(_) | Type::Task(_) | Type::OwnLink => true,
            Type::Array(id) => self.moves(self.arrays[id].item),
            Type::Enum(id) => self.enums[id].moves,
            Type::Param(id) => self.params[id].moves(),
            _ => false,
        }
    }

    /// The types of the values inside. What is in a List or Map is kept
    /// elsewhere, so that does not count. An Array counts like one of its elements, as all others have the
    /// same type.
    fn parts(&self, ty: Type) -> Vec<Type> {
        match ty {
            Type::Struct(id) => self.structs[id].fields.iter().map(|f| f.ty).collect(),
            Type::Enum(id) => {
                let variants = self.enums[id].variants.iter();
                variants.flat_map(|v| v.payload.iter().copied()).collect()
            }
            Type::Array(id) => vec![self.arrays[id].item],
            _ => Vec::new(),
        }
    }

    /// Works out the size of a type and everything in it. Returns false after
    /// reporting that the type is too large or contains itself.
    ///
    /// `span` is what to point at, and `depth` is how many types are being
    /// measured, including this one.
    fn measure(&mut self, ty: Type, span: Span, depth: usize, diags: &mut Vec<Diagnostic>) -> bool {
        if self.measured.contains_key(&ty) {
            return true;
        }
        let generic = self.generics.get(&ty).map(|instance| instance.generic);
        if generic.is_some_and(|generic| self.broken.contains(&generic)) {
            let size = Size::Known {
                values: 1,
                nesting: 1,
                moves: true,
            };
            self.measured.insert(ty, size);
            return true;
        }
        self.measured.insert(ty, Size::Open);
        // An enum also holds which variant it is.
        let mut values = usize::from(matches!(ty, Type::Enum(_)));
        let mut nesting = 1;
        let mut moves = matches!(ty, Type::Struct(id) if self.structs[id].moves());
        let mut fits = true;
        let mut limit = None;
        for part in self.parts(ty) {
            if !matches!(part, Type::Struct(_) | Type::Enum(_) | Type::Array(_)) {
                // A Decimal takes up two registers.
                values += if part == Type::Decimal { 2 } else { 1 };
                moves |= self.moves(part);
                continue;
            }
            if depth == MAX_NESTING && !self.measured.contains_key(&part) {
                limit = Some(format!("types can nest {MAX_NESTING} levels"));
                break;
            }
            self.measure(part, span, depth + 1, diags);
            match self.measured[&part] {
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
        self.measured.insert(ty, size);
        fits
    }
}

/// What a declaration of this type starts with.
fn keyword(ty: Type) -> &'static str {
    match ty {
        Type::Enum(_) => "enum",
        Type::Trait(_) => "trait",
        _ => "struct",
    }
}

/// The error for using something of another module that is not `pub`.
pub fn private(name: &Ident, path: &str, keyword: &str, defined: Span) -> Diagnostic {
    Diagnostic::new(
        "E0338",
        name.span,
        format!("`{}` is private to `{path}`", name.name),
        "not for other modules",
    )
    .note(defined, "not declared with `pub`")
    .help(format!("to share it, write `pub {keyword} {}`", name.name))
}

/// The error for an import with a name that already means something.
pub fn name_taken(name: &Ident, first: Span) -> Diagnostic {
    Diagnostic::new(
        "E0301",
        name.span,
        format!("`{}` is already defined in this file", name.name),
        "also the name of a module",
    )
    .note(first, "first definition")
    .help("give the module another name, as in `import shop/orders as o`")
}

/// The type with this name, if it is built in and contains no other types.
pub fn primitive(name: &str) -> Option<Type> {
    let found = PRIMITIVES.iter().find(|(known, _)| *known == name);
    found.map(|&(_, ty)| ty)
}

pub fn is_primitive(ty: Type) -> bool {
    PRIMITIVES.iter().any(|&(_, known)| known == ty)
}

pub fn is_builtin(name: &str) -> bool {
    PRIMITIVES.iter().any(|(known, _)| *known == name)
        || GENERICS.iter().any(|(known, ..)| *known == name)
        || [JSON, FILE_ERROR, FILE, ENV, INPUT, SELF, SQL].contains(&name)
}

/// What a type with this name in other languages is here.
pub fn other_name(name: &str) -> Option<&'static str> {
    let found = OTHER_NAMES.iter().find(|(other, _)| *other == name);
    found.map(|(_, help)| *help)
}

pub fn builtin_name(name: &Ident) -> Diagnostic {
    Diagnostic::new(
        "E0301",
        name.span,
        format!("`{}` is a built-in type", name.name),
        "choose another name",
    )
}

/// Checks the names in a declaration: at least one member, and none twice.
fn check_members<'n>(
    kind: &str,
    member: &str,
    name: &Ident,
    members: impl Iterator<Item = &'n Ident>,
    funcs: &[ast::Func],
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
    let mut known: HashMap<&str, Span> = HashMap::new();
    for func in funcs {
        let name = &func.name;
        if let Some(&first) = seen.get(name.name.as_str()) {
            let message = format!("`{}` is already a {member}", name.name);
            diags.push(
                Diagnostic::new("E0317", name.span, message, "also the name of a function")
                    .note(first, format!("the {member}")),
            );
        } else if let Some(first) = known.insert(&name.name, name.span) {
            diags.push(twice("function", name, first));
        }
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
