use std::collections::{HashMap, HashSet};

use cns_syntax::ast::{self, BinOp, Ident, Path, UnOp};
use cns_syntax::{
    Diagnostic, FROM_JSON, HIDDEN, Program as Source, START, STD, STD_JSON, STD_LISTS, STD_VECTORS,
    Span, TO_JSON, Tests, VECTORS, is_std_path,
};

use crate::channels::is_channel_method;
use crate::constants::Constants;
use crate::effects::{Effects, Use, What, Written};
use crate::forms::{Does, Forms, wrong_form};
use crate::functions::{CALL, PASS_ON, chooses};
use crate::generics::{CHOICE, Request, Versions};
use crate::godot;
use crate::hir::*;
use crate::methods::{TO_STRING, check_traits, declare_traits};
use crate::names::closest;
use crate::natives::{float_help, in_std, method_call, time_arithmetic, time_help};
use crate::numbers::{conversion, is_open, number_help, sides_help};
use crate::raw::in_raw;
use crate::types::{Found, Types, name_taken, other_name, private, twice};
use crate::vectors;

const BUILTINS: &[&str] = &[
    "print",
    "to_string",
    "to_int",
    "to_float",
    "to_decimal",
    "to_int8",
    "to_int16",
    "to_int32",
    "to_uint8",
    "to_uint16",
    "to_uint32",
    "to_uint64",
    "to_float32",
    TO_JSON,
    FROM_JSON,
    "copy",
    "sleep",
    "assert",
];

/// Whether this is a function or variant that every file has.
pub fn is_builtin_function(name: &str) -> bool {
    BUILTINS.contains(&name) || BUILTIN_VARIANTS.contains(&name)
}

/// How to get something from where it cannot be moved from, if it cannot be copied.
fn take_out(what: OnlyOne) -> String {
    let first = "take it out of the List or Map first, with `remove`";
    match what {
        OnlyOne::Task => format!("{first}; to wait for a whole List, write `tasks.wait_all()`"),
        OnlyOne::Transaction => first.to_string(),
    }
}
/// Variants of the built-in enums, which are written without the enum's name.
pub const BUILTIN_VARIANTS: &[&str] = &["Some", "None", "Ok", "Err"];

/// What a function without a body stands for.
#[derive(Clone, Copy)]
pub enum Builtin {
    /// It is part of the VM.
    Native(Native),
    Raw(RawOp),
}

pub struct Signature {
    pub module: usize,
    pub public: bool,
    /// The struct or enum it is in.
    pub of: Option<Type>,
    /// False for a function in a trait as seen by generic code, where it depends
    /// on the type what is called.
    pub has_body: bool,
    /// Set for a function of the standard library that has no body.
    pub builtin: Option<Builtin>,
    /// True if it is in C.
    pub in_c: bool,
    /// True if the compiler wrote it.
    pub is_derived: bool,
    /// True if it is called on a value, which is then the first parameter.
    pub has_self: bool,
    /// Not set for a generic function: each version of it has its own.
    pub id: FuncId,
    /// The type parameters of a generic function, after those of the type it
    /// is in.
    pub own: Vec<ParamId>,
    pub params: Vec<(Mode, Type)>,
    pub ret: Type,
    pub span: Span,
    /// How long the body is in the source, in bytes.
    pub length: usize,
}

/// Checks a parsed program, returning every error found.
pub fn check(program: &Source) -> Result<Program, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let mut types = Types::declare(program, &mut diags);
    let all = functions(program);
    // Positions in `all` and `signatures`, by module and name.
    let mut ids: HashMap<(usize, &str), usize> = HashMap::new();
    // The same for functions in structs and enums, by type and name.
    let mut members: HashMap<(Type, &str), usize> = HashMap::new();
    let mut signatures = Vec::new();
    let mut plain = 0;

    for (
        id,
        &Item {
            module, of, func, ..
        },
    ) in all.iter().enumerate()
    {
        types.module = module;
        let name = &func.name;
        if let Some((Type::Trait(_), _)) = of {
            // These are found by way of the types that have the trait.
        } else if let Some((ty, _)) = of {
            // Names that appear twice were reported with the type.
            members.entry((ty, &name.name)).or_insert(id);
        } else if is_builtin_function(&name.name) && types.raw != Some(module) {
            diags.push(Diagnostic::new(
                "E0301",
                name.span,
                format!("`{}` is a built-in function", name.name),
                "choose another name",
            ));
        } else if let Some(&first) = ids.get(&(module, name.name.as_str())) {
            let first: &Signature = &signatures[first];
            let message = match all[id].test {
                Some(_) => "two tests in this file have the same name".to_string(),
                None => format!("function `{}` is defined twice", name.name),
            };
            diags.push(
                Diagnostic::new("E0301", name.span, message, "second definition")
                    .note(first.span, "first definition"),
            );
        } else {
            ids.insert((module, &name.name), id);
        }
        let new = types.declare_params(&func.type_params, &mut diags);
        let mut own = Vec::new();
        if let Some((ty, outer)) = of {
            own.extend_from_slice(types.own_params(ty));
            for param in &func.type_params {
                let first = outer.iter().find(|p| p.name.name == param.name.name);
                if let Some(first) = first {
                    diags.push(twice("type parameter", &param.name, first.name.span));
                }
            }
        }
        own.extend_from_slice(&new);
        // In a trait, the type that has it is left open as well.
        let mut this = of.map(|(ty, _)| ty);
        let mut in_trait = false;
        if let Some((Type::Trait(id), _)) = of {
            own.push(types.self_param(id));
            this = Some(Type::Param(types.self_param(id)));
            in_trait = true;
        }
        types.enter_params(&own);
        let public = func.public && of.is_none_or(|(ty, _)| types.is_public(ty));
        types.param_traits(&func.type_params, &new, public.then_some(name), &mut diags);
        let receiver = func.receiver.as_ref().zip(this);
        let receiver = receiver.map(|(receiver, ty)| (receiver.mode, ty));
        let params = func.params.iter();
        let params = params.map(|p| (p.mode, types.resolve(&p.ty, &mut diags)));
        let params: Vec<(Mode, Type)> = receiver.into_iter().chain(params).collect();
        let ret = match &func.ret {
            Some(ty) => types.resolve(ty, &mut diags),
            None => Type::Unit,
        };
        if public {
            let exposed = func.params.iter().map(|param| &param.ty).chain(&func.ret);
            for ty in exposed {
                types.check_exposed(ty, name, &mut diags);
            }
        }
        let used: Vec<Type> = params.iter().map(|&(_, ty)| ty).chain([ret]).collect();
        let place = "parameter or the result";
        types.check_used(&func.type_params, &used, place, &mut diags);
        if let Some((_, outer)) = of
            && !in_trait
            && let Some(param) = types.unused(outer, &used)
        {
            let message = format!("a call to `{}` cannot tell what `{param}` is", name.name);
            let label = format!("`{param}` is not in a parameter or the result");
            diags.push(
                Diagnostic::new("E0335", name.span, message, label)
                    .help("add `self`, or move the function out of the type"),
            );
        }
        if func.library.is_some() {
            types.check_external(func, &params, ret, &mut diags);
        }
        let path = &program.modules[module].path;
        let builtin = match func.has_body || func.library.is_some() {
            true => None,
            false => match in_raw(path, &name.name) {
                Some(op) => Some(Builtin::Raw(op)),
                None => in_std(path, &name.name).map(Builtin::Native),
            },
        };
        let id = plain;
        plain += usize::from(own.is_empty() && builtin.is_none());
        // The text form goes where the type goes.
        let is_text = of.is_some() && name.name == TO_STRING;
        // So does what turns it into JSON or back, if the type says that it has this.
        let does = Does::named(&name.name).zip(of.filter(|_| !in_trait));
        let asked = does.and_then(|(does, (ty, _))| {
            let span = types.asks_for(ty, does.needs()?)?;
            Some((does, ty, span))
        });
        let signature = Signature {
            module,
            public: match of {
                Some((ty, _)) if in_trait => types.is_public(ty),
                _ => func.public || is_text || asked.is_some(),
            },
            of: of.map(|(ty, _)| ty),
            has_body: true,
            builtin,
            in_c: func.library.is_some(),
            is_derived: func.is_derived,
            has_self: receiver.is_some(),
            id,
            own,
            params,
            ret,
            span: name.span,
            length: (func.body.span.end - func.body.span.start) as usize,
        };
        if is_text && !used.contains(&Type::Error) && !signature.gives_text() {
            diags.push(
                Diagnostic::new(
                    "E0341",
                    name.span,
                    "`to_string` gives the text form of a type",
                    "not declared as it has to be",
                )
                .help("write `fn to_string(self) -> String`, or choose another name"),
            );
        }
        if let Some((does, ty, asked)) = asked
            && !func.is_derived
            && !used.contains(&Type::Error)
            && let Some(right) = wrong_form(does, ty, &signature, &mut types, &mut diags)
        {
            let message = format!("`{0}` is not what `{1}` asks for", name.name, does.name());
            diags.push(
                Diagnostic::new("E0342", name.span, message, "declared differently")
                    .note(asked, "asked for here")
                    .help(format!("write `{right}`")),
            );
        }
        signatures.push(signature);
    }

    let defaults = declare_traits(
        program,
        &all,
        &mut types,
        &mut members,
        &mut signatures,
        &mut diags,
    );
    check_traits(
        program,
        &mut types,
        &defaults,
        &mut members,
        &mut signatures,
        &mut diags,
    );

    let scripts = godot::scripts(program, &mut types, &members, &signatures, &mut diags);

    let mut constants = Constants::new(program);
    for (m, module) in program.modules.iter().enumerate() {
        types.module = m;
        let main = ids
            .get(&(m, "main"))
            .filter(|_| program.purpose.is_for_godot);
        if let Some(&main) = main.filter(|_| m != 0 && module.package == 0) {
            let message = "a program for Godot has no `main`";
            let label = "nobody calls this";
            diags.push(
                Diagnostic::new("E0302", signatures[main].span, message, label).help(
                    "Godot starts the game; what happens first goes into `ready` of a script",
                ),
            );
        }
        for import in &module.file.imports {
            if let Some(&func) = ids.get(&(m, import.name.name.as_str())) {
                diags.push(name_taken(&import.name, signatures[func].span));
            }
        }
        for constant in &module.file.constants {
            let name = &constant.name;
            let func = ids.get(&(m, name.name.as_str()));
            let func = func.map(|&func| signatures[func].span);
            constants.declare(m, constant, func, &types, &mut diags);
        }
    }

    let tests = all.iter().zip(&signatures);
    let tests = tests.filter_map(|(item, signature)| {
        let test = item.test?;
        Some(Test {
            name: test.name.clone(),
            has_faults: test.has_faults,
            module: item.module,
            func: signature.id,
        })
    });
    let tests: Vec<Test> = tests.collect();
    let main = ids.get(&(0, "main")).copied();
    match main {
        None if program.purpose.tests == Tests::Wanted && !tests.is_empty() => {}
        None => diags.push(
            Diagnostic::new(
                "E0302",
                Span::default(),
                "no `main` function",
                "the program starts at `main`",
            )
            .help("add `fn main() { ... }`"),
        ),
        Some(id) => {
            let signature = &signatures[id];
            let plain = signature.params.is_empty() && signature.own.is_empty();
            if !plain {
                diags.push(Diagnostic::new(
                    "E0302",
                    signature.span,
                    "`main` cannot have parameters",
                    "change this to `fn main()`",
                ));
            } else if ![Type::Unit, Type::Error].contains(&signature.ret)
                && !types.is_exit(signature.ret)
            {
                let message = format!("`main` cannot give `{}`", types.name(signature.ret));
                diags.push(
                    Diagnostic::new("E0302", signature.span, message, "the program starts here")
                        .help(
                            "it can give nothing, or a Result such as `Result<Int, String>`, with the \
                             exit code or an error",
                        ),
                );
            }
        }
    }
    // A `main` with a result is called by the compiler, which looks at that.
    let main = ids.get(&(0, START)).copied().or(main);

    let forms = Forms::new(program, &ids, &members);
    // What the compiler wrote only makes sense if all that is declared does.
    let skips_derived = !diags.is_empty();
    let mut versions = Versions::new(plain);
    let mut funcs = Vec::new();
    let mut generic = Vec::new();
    let mut uses = Vec::new();
    let mut written = Vec::new();
    let mut checker = Checker {
        types: &mut types,
        ids: &ids,
        members: &members,
        constants: &mut constants,
        forms,
        signatures: &signatures,
        versions: &mut versions,
        uses: &mut uses,
        index: 0,
        is_test: false,
        // There are no effects in a constant.
        origin: Some(Span::default()),
        ret: Type::Unit,
        locals: Vec::new(),
        scopes: vec![HashMap::new()],
        aliases: Vec::new(),
        loops: Vec::new(),
        task_scopes: Vec::new(),
        unsafes: Vec::new(),
        used: HashSet::new(),
        diags: &mut diags,
    };
    checker.calculate_constants();
    for (index, (item, signature)) in all.iter().zip(&signatures).enumerate() {
        types.module = item.module;
        types.enter_params(&signature.own);
        let checker = Checker {
            types: &mut types,
            ids: &ids,
            members: &members,
            constants: &mut constants,
            forms,
            signatures: &signatures,
            versions: &mut versions,
            uses: &mut uses,
            index,
            is_test: item.test.is_some(),
            origin: None,
            ret: signature.ret,
            locals: Vec::new(),
            scopes: vec![HashMap::new()],
            aliases: Vec::new(),
            loops: Vec::new(),
            task_scopes: Vec::new(),
            unsafes: Vec::new(),
            used: HashSet::new(),
            diags: &mut diags,
        };
        let name = match signature.of {
            Some(ty) => format!("{}.{}", checker.types.base_name(ty), item.func.name.name),
            None => item.func.name.name.clone(),
        };
        let module = &program.modules[item.module];
        let in_std = Some(module.path.trim_start_matches("std/"));
        let in_std = in_std.filter(|_| module.package == STD && is_std_path(&module.path));
        written.push(Written {
            name: name.clone(),
            module: item.module,
            span: signature.span,
            in_std: in_std.map(|std| match module.path.as_str() {
                // Programs only know these two.
                STD_JSON if name.ends_with("_to") => TO_JSON.to_string(),
                STD_JSON => FROM_JSON.to_string(),
                STD_LISTS | STD_VECTORS => name.clone(),
                _ => format!("{std}.{name}"),
            }),
        });
        if signature.builtin.is_some() || skips_derived && signature.is_derived {
            continue;
        }
        let checked = checker.func(item.func, &signature.params, name);
        match signature.own.is_empty() {
            true => funcs.push(checked),
            false => generic.push(checked),
        }
    }
    if diags.is_empty() {
        godot::check_forgotten(&scripts, &members, &signatures, &uses, &mut diags);
    }
    // Now that generic functions are known to be right for any type, they are
    // checked again for each combination of types they are used with. That may
    // ask for more versions. The only thing that can go wrong is that there is
    // no end to them, or that a type gets too large.
    let mut choices = Vec::new();
    while diags.is_empty()
        && let Some(request) = versions.work.pop_front()
    {
        let Request {
            func: index,
            types: given,
            origin,
        } = request;
        if index == CHOICE {
            // Which functions there are is only known at the end.
            choices.push((funcs.len(), given[0], origin));
            funcs.push(chooses(&types, given[0], origin, &[]));
            continue;
        }
        let (func, signature) = (all[index].func, &signatures[index]);
        types.module = signature.module;
        // Those of the type come before those of the function itself.
        let (outer, inner) = given.split_at(given.len() - func.type_params.len());
        let mut name = with_args(&types, &func.name.name, inner);
        match (signature.of, outer.last()) {
            // The type that has the trait says more than the trait.
            (Some(Type::Trait(_)), Some(&ty)) => name = format!("{}.{name}", types.name(ty)),
            (Some(ty), _) => {
                name = format!("{}.{name}", with_args(&types, &types.base_name(ty), outer));
            }
            (None, _) => {}
        }
        types.enter_args(&signature.own, &given);
        let found = Found {
            params: signature.own.clone(),
            types: given.into_iter().map(Some).collect(),
        };
        let params = signature.params.iter();
        let params = params.map(|&(mode, ty)| {
            let ty = types.replace(ty, &found, origin, &mut diags);
            (mode, ty)
        });
        let params: Vec<(Mode, Type)> = params.collect();
        let ret = types.replace(signature.ret, &found, origin, &mut diags);
        let checker = Checker {
            types: &mut types,
            ids: &ids,
            members: &members,
            constants: &mut constants,
            forms,
            signatures: &signatures,
            versions: &mut versions,
            uses: &mut uses,
            index,
            is_test: false,
            origin: Some(origin),
            ret,
            locals: Vec::new(),
            scopes: vec![HashMap::new()],
            aliases: Vec::new(),
            loops: Vec::new(),
            task_scopes: Vec::new(),
            unsafes: Vec::new(),
            used: HashSet::new(),
            diags: &mut diags,
        };
        funcs.push(checker.func(func, &params, name));
        for diag in &mut diags {
            if diag.span != origin {
                *diag = diag.clone().note(origin, "follows from this call");
            }
        }
    }

    // What they are called should not depend on the last module that was looked at.
    types.module = 0;
    for (at, ty, origin) in choices {
        funcs[at] = chooses(&types, ty, origin, &funcs);
    }

    // Whatever is wrong with the constant should have been found.
    if let (true, Some(span)) = (diags.is_empty(), types.sizes.unknown) {
        diags.push(crate::types::sizes::not_known(span));
    }
    let effects = match diags.is_empty() {
        true => {
            // This can lead to types that no code has.
            let counts = types.counts();
            let found = Effects::find(written, &uses, &signatures, forms, &mut types, &mut diags);
            types.forget(counts);
            found
        }
        false => Effects::default(),
    };

    let main = main.map(|main| signatures[main].id);
    match main.or(tests.first().map(|test| test.func)) {
        Some(main) if diags.is_empty() => Ok(Program {
            structs: types.structs,
            enums: types.enums,
            lists: types.lists,
            arrays: types.arrays,
            maps: types.maps,
            tasks: types.tasks,
            channels: types.channels,
            pointers: types.pointers,
            functions: types.functions,
            params: types.params,
            funcs,
            generic,
            main,
            tests,
            is_for_godot: program.purpose.is_for_godot,
            scripts,
            effects,
        }),
        _ => {
            diags.sort_by_key(|d| d.span.start);
            Err(diags)
        }
    }
}

/// A function in the program.
pub struct Item<'p> {
    module: usize,
    /// The struct, enum or trait it is in, with the parameters of that type.
    pub of: Option<(Type, &'p [ast::TypeParam])>,
    pub func: &'p ast::Func,
    /// Set if this is what a test does.
    test: Option<&'p ast::Test>,
}

fn functions<'p>(program: &'p Source) -> Vec<Item<'p>> {
    let mut all = Vec::new();
    // Declared types got their ids in this order.
    let (mut structs, mut enums, mut traits) = (0, 0, 0);
    for (module, source) in program.modules.iter().enumerate() {
        let mut add = |of: Option<(Type, &'p [ast::TypeParam])>, funcs| {
            // Those in a trait without a body are written by each type.
            let items = <[ast::Func]>::iter(funcs);
            let items = items.filter(|func| func.has_body || of.is_none());
            all.extend(items.map(|func| Item {
                module,
                of,
                func,
                test: None,
            }));
        };
        add(None, &source.file.funcs);
        for decl in &source.file.structs {
            add(
                Some((Type::Struct(structs), &decl.type_params)),
                &decl.funcs,
            );
            structs += 1;
        }
        for decl in &source.file.enums {
            add(Some((Type::Enum(enums), &decl.type_params)), &decl.funcs);
            enums += 1;
        }
        for decl in &source.file.traits {
            add(Some((Type::Trait(traits), &decl.type_params)), &decl.funcs);
            traits += 1;
        }
        all.extend(source.file.tests.iter().map(|test| Item {
            module,
            of: None,
            func: &test.func,
            test: Some(test),
        }));
    }
    all
}

/// A name with the types it was given, such as `Pair<Int, String>`.
fn with_args(types: &Types, name: &str, args: &[Type]) -> String {
    if args.is_empty() {
        return name.to_string();
    }
    let args: Vec<String> = args.iter().map(|&ty| types.name(ty)).collect();
    format!("{name}<{}>", args.join(", "))
}

/// True if control never runs off the end of `stmts`.
pub fn always_leaves(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match &stmt.kind {
        StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue => true,
        StmtKind::If { arms, otherwise } => {
            always_leaves(otherwise) && arms.iter().all(|(_, body)| always_leaves(body))
        }
        StmtKind::While { cond, breaks, .. } => {
            matches!(cond.kind, ExprKind::Bool(true)) && !breaks
        }
        StmtKind::Scope { body, .. } => always_leaves(body),
        StmtKind::Expr(expr) => match &expr.kind {
            ExprKind::Match(found) => found.arms.iter().all(|arm| match &arm.body {
                ArmBody::Block(body) => always_leaves(body),
                ArmBody::Value(_) => false,
            }),
            _ => false,
        },
        _ => false,
    })
}

/// What a name in scope stands for.
#[derive(Clone, Copy)]
pub enum Named {
    Local(LocalId),
    Alias(AliasId),
}

pub struct Checker<'a, 'p> {
    pub types: &'a mut Types<'p>,
    ids: &'a HashMap<(usize, &'p str), usize>,
    pub members: &'a HashMap<(Type, &'p str), usize>,
    pub constants: &'a mut Constants<'p>,
    pub forms: Forms<'a, 'p>,
    pub signatures: &'a [Signature],
    pub versions: &'a mut Versions,
    uses: &'a mut Vec<Use>,
    /// Which function this is, by its position in the program.
    index: usize,
    /// True if this is what a test does. There, `?` stops the test.
    pub is_test: bool,
    /// If this is a version of a generic function: the call that led to it.
    pub origin: Option<Span>,
    pub ret: Type,
    pub locals: Vec<Local>,
    pub aliases: Vec<Alias>,
    pub scopes: Vec<HashMap<String, Named>>,
    /// For each loop around the current statement, whether it has a `break`.
    loops: Vec<bool>,
    /// For each `scope` around the current statement: how many locals there were
    /// before it, and where it starts.
    pub task_scopes: Vec<(LocalId, Span)>,
    /// For each `unsafe` around the current code, whether something in it needs that.
    pub unsafes: Vec<bool>,
    /// The variables that are mentioned after their declaration.
    pub used: HashSet<LocalId>,
    pub diags: &'a mut Vec<Diagnostic>,
}

impl<'a> Checker<'a, '_> {
    /// Notes something that can give the function an effect. Versions of generic
    /// functions do nothing that is not in the function as written.
    pub fn note_use(&mut self, what: What, span: Span) {
        if self.origin.is_none() {
            let by = self.index;
            self.uses.push(Use { by, span, what });
        }
    }

    /// Checks a whole function.
    fn func(mut self, func: &ast::Func, params: &[(Mode, Type)], name: String) -> Func {
        let receiver = func.receiver.iter().map(|receiver| &receiver.name);
        let names = receiver.chain(func.params.iter().map(|param| &param.name));
        for (name, &(mode, ty)) in names.zip(params) {
            self.declare(name, ty, Binding::Param(mode));
        }
        if let Some(library) = &func.library {
            return Func {
                in_c: Some(InC {
                    name,
                    library: library.name.clone(),
                    span: library.span,
                }),
                name: func.name.name.clone(),
                is_instance: false,
                name_span: func.name.span,
                params: params.len(),
                locals: self.locals,
                aliases: self.aliases,
                ret: self.ret,
                body: Vec::new(),
            };
        }
        let body = self.block(&func.body);
        self.check_forgotten();
        if !matches!(self.ret, Type::Unit | Type::Error) && !always_leaves(&body) {
            let end = func.body.span.end;
            self.diags.push(
                Diagnostic::new(
                    "E0303",
                    Span {
                        start: end - 1,
                        end,
                    },
                    format!("`{}` can end without returning a value", func.name.name),
                    "reached without a `return`",
                )
                .note(
                    func.ret.as_ref().map_or(func.name.span, |t| t.span),
                    format!("promises to return {}", self.types.name(self.ret)),
                ),
            );
        }
        Func {
            name,
            is_instance: self.origin.is_some(),
            name_span: func.name.span,
            params: params.len(),
            locals: self.locals,
            aliases: self.aliases,
            ret: self.ret,
            in_c: None,
            body,
        }
    }

    /// The declared function that a call to `name` means, and its position.
    pub fn signature(&self, name: &Ident) -> Option<(usize, &'a Signature)> {
        if self.lookup(&name.name).is_some() {
            return None;
        }
        let own = (self.types.module, name.name.as_str());
        let (module, name) = self.hidden(&name.name).unwrap_or(own);
        self.signature_in(module, name)
    }

    /// The position of a function that is in no type.
    pub fn function_index(&self, module: usize, name: &str) -> Option<usize> {
        self.ids.get(&(module, name)).copied()
    }

    pub fn signature_in(&self, module: usize, name: &str) -> Option<(usize, &'a Signature)> {
        let index = self.function_index(module, name)?;
        let signatures = self.signatures;
        Some((index, &signatures[index]))
    }

    /// If `expr` is the name of a module, as in `orders.total()`, returns the
    /// name and the module.
    pub fn module_named(&self, expr: &ast::Expr) -> Option<(Ident, usize)> {
        let ast::ExprKind::Name(name) = &expr.kind else {
            return None;
        };
        let module = self.types.imported(name)?;
        let name = Ident {
            name: name.clone(),
            span: expr.span,
        };
        self.lookup(&name.name).is_none().then_some((name, module))
    }

    /// Says why `name` cannot be used from a module, for a `call` or otherwise.
    fn not_in_module(&mut self, module: &Ident, index: usize, name: &Ident, call: bool) -> Expr {
        let full = format!("{}.{}", module.name, name.name);
        let func = self.signature_in(index, &name.name).map(|(_, found)| found);
        let ty = self.types.public_type(index, &name.name);
        let constant = self.constants.find(index, &name.name);
        let diag = if let Some(func) = func.filter(|func| !func.public) {
            private(name, self.types.path(index), "fn", func.span)
        } else if let Some(constant) = constant.filter(|constant| !constant.public) {
            private(name, self.types.path(index), "const", constant.name.span)
        } else if let Some(diag) = self.types.private_type(index, name) {
            diag
        } else if let Some(diag) = self.types.refused_class(index, module, name) {
            diag
        } else {
            let (what, help) = match ty {
                Some(Type::Enum(_)) => (
                    "is an enum",
                    Some(format!("name one of its variants: `{full}.Variant`")),
                ),
                Some(Type::Trait(_)) => ("is a trait", None),
                Some(Type::Object(class)) => ("is a class of Godot", self.types.making(class)),
                Some(Type::Named(kind)) => {
                    let example = self.types.example(kind);
                    let help =
                        example.map(|one| format!("name one of its numbers, such as `{one}`"));
                    ("is a type", help)
                }
                Some(Type::Rid) => ("is a type", None),
                Some(_) => (
                    "is a struct",
                    Some(format!("to make one, write `{full} {{ ... }}`")),
                ),
                None if func.is_some() => (
                    "is a function",
                    Some(format!("to call it, write `{full}(...)`; {PASS_ON}")),
                ),
                None if constant.is_some() => ("is a constant", None),
                None => {
                    let ids = self.ids.iter();
                    let funcs =
                        ids.filter(|&(&(m, _), &f)| m == index && self.signatures[f].public);
                    let names = funcs.map(|(&(_, name), _)| name);
                    let names = names.chain(self.types.public_types(index));
                    let names = names.chain(self.constants.names(index, true));
                    let numbers = self.types.godot_numbers(index);
                    let names = names.chain(numbers.map(|name| -> &str { name }));
                    let similar = closest(&name.name, names);
                    let help = similar.map(|s| format!("did you mean `{}.{s}`?", module.name));
                    ("", help)
                }
            };
            let message = match (what, call) {
                ("", true) => format!("module `{}` has no function `{}`", module.name, name.name),
                ("", false) => format!("module `{}` has no `{}`", module.name, name.name),
                (_, true) => format!("`{full}` {what}, not a function"),
                (_, false) => format!("`{full}` {what}, not a value"),
            };
            let mut diag = Diagnostic::new("E0311", name.span, message, "cannot be used here");
            diag.help = help;
            diag
        };
        self.diags.push(diag);
        error(name.span)
    }

    /// Adds advice to an error about `expr.name` or `expr.name()`, if it looks
    /// like `expr` was meant to be a module.
    fn suggest_module(&mut self, base: &ast::Expr, name: &Ident, before: usize) {
        let ast::ExprKind::Name(module) = &base.kind else {
            return;
        };
        let hidden = self.lookup(module).is_some() && self.types.imported(module).is_some();
        for diag in &mut self.diags[before..] {
            if hidden && diag.span == name.span {
                diag.help = Some(format!(
                    "`{module}` is a variable here, which hides the module; rename one of them"
                ));
            } else if diag.code == "E0311" && diag.span == base.span && diag.help.is_none() {
                diag.help = Some(format!(
                    "to use a module, import it at the top of the file: `import {module}`"
                ));
            }
        }
    }

    /// Adds a variable without giving it a name in scope.
    pub fn new_local(&mut self, name: &Ident, ty: Type, binding: Binding) -> LocalId {
        self.locals.push(Local {
            name: name.name.clone(),
            ty,
            binding,
            span: name.span,
        });
        self.locals.len() - 1
    }

    pub fn declare(&mut self, name: &Ident, ty: Type, binding: Binding) -> Place {
        let local = self.new_local(name, ty, binding);
        self.add_name(name, Named::Local(local));
        Place {
            local,
            path: Vec::new(),
            alias: None,
        }
    }

    pub fn add_name(&mut self, name: &Ident, named: Named) {
        // `_` is for values that nobody needs, so it cannot be referred to.
        if name.name == "_" {
            return;
        }
        let scope = self.scopes.last_mut().expect("a scope is always open");
        if let Some(first) = scope.insert(name.name.clone(), named) {
            let first = match first {
                Named::Local(id) => self.locals[id].span,
                Named::Alias(id) => self.aliases[id].span,
            };
            self.diags.push(
                Diagnostic::new(
                    "E0305",
                    name.span,
                    format!("`{}` is already defined in this block", name.name),
                    "defined again here",
                )
                .note(first, "first defined here"),
            );
        }
    }

    pub fn lookup(&self, name: &str) -> Option<Named> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    /// How an expression that `is_borrowed` or has a `root` might be written.
    /// Anything complicated in it is left out.
    pub fn text(&self, expr: &Expr) -> String {
        let short = |expr: &Expr| match &expr.kind {
            ExprKind::Int(n) => n.to_string(),
            ExprKind::Str(s) if s.len() < 20 => format!("\"{}\"", s.escape_debug()),
            ExprKind::Place(place) => self.place_name(place),
            _ => "...".to_string(),
        };
        match &expr.kind {
            ExprKind::Place(place) => self.place_name(place),
            ExprKind::Element(element) => {
                let name = format!("{}[{}]", self.text(&element.of), short(&element.key));
                let item = match element.of.ty {
                    Type::List(id) => self.types.lists[id].item,
                    Type::Array(id) => self.types.arrays[id].item,
                    Type::Map(id) => self.types.maps[id].value,
                    _ => return name,
                };
                with_path(name, item, &element.path, &self.types.structs)
            }
            ExprKind::Method { base, args, .. } if expr.is_borrowed() => {
                let args: Vec<String> = args.iter().map(short).collect();
                format!("{}.get({})", self.text(base), args.join(", "))
            }
            _ => "...".to_string(),
        }
    }

    fn place_name(&self, place: &Place) -> String {
        place.name(&self.types.structs, &self.locals, &self.aliases)
    }

    pub fn block(&mut self, block: &ast::Block) -> Vec<Stmt> {
        self.scopes.push(HashMap::new());
        let stmts = block.stmts.iter().filter_map(|s| self.stmt(s)).collect();
        self.scopes.pop();
        stmts
    }

    /// Also returns whether the body has a `break` for this loop.
    fn loop_body(&mut self, block: &ast::Block) -> (Vec<Stmt>, bool) {
        self.loops.push(false);
        let stmts = self.block(block);
        (stmts, self.loops.pop() == Some(true))
    }

    /// Returns `None` only after reporting an error.
    fn stmt(&mut self, stmt: &ast::Stmt) -> Option<Stmt> {
        let kind = match &stmt.kind {
            ast::StmtKind::Let {
                name,
                ty,
                mutable,
                init,
            } => {
                let annotation = ty.as_ref();
                let want = annotation.map(|ty| self.types.resolve(ty, self.diags));
                let init = self.value(init, want);
                let init = self.consume(init);
                let ty = match annotation.zip(want) {
                    Some((annotation, ty)) => {
                        let declared = format!("declared as {}", self.types.name(ty));
                        self.expect_type(&init, ty, |d| d.note(annotation.span, declared));
                        ty
                    }
                    None => init.ty,
                };
                let binding = if *mutable { Binding::Var } else { Binding::Let };
                // Declared after its initializer, so `let x = x` means the outer x.
                StmtKind::Set(self.declare(name, ty, binding), init)
            }
            ast::StmtKind::Assign { target, op, value } => {
                let target = self.expr(target, None);
                let want = match op {
                    None => true,
                    // As in `both_sides`.
                    Some(op) => is_open(value) && !op.is_shift(),
                };
                let value = self.value(value, want.then_some(target.ty));
                let Some(place) = target.root().cloned() else {
                    // Anything else is an unknown name, which was just reported.
                    if target.ty != Type::Error {
                        let (message, help) = match target.kind {
                            ExprKind::Native(Native::ByteAt, _) => (
                                "Bytes never change",
                                "`.to_list()` gives a List<UInt8>, which can, and its `.to_bytes()` goes back",
                            ),
                            _ => (
                                "a constant cannot change",
                                "a variable that changes is declared in a function, with `var`",
                            ),
                        };
                        let diag = Diagnostic::new("E0306", target.span, message, "assigned here");
                        self.diags.push(diag.help(help));
                    }
                    return None;
                };
                let text = self.text(&target);
                self.check_mutable(&place, &text, target.span, "assigned here");
                let ty = target.ty;
                let whole = matches!(target.kind, ExprKind::Place(_));
                let old = Expr {
                    kind: match whole {
                        true => ExprKind::Place(place.clone()),
                        false => ExprKind::Old,
                    },
                    ..target
                };
                let value = match op {
                    None => self.consume(value),
                    Some(op) => self.binary(*op, old, value, stmt.span),
                };
                self.expect_type(&value, ty, |d| d);
                if whole {
                    StmtKind::Set(place, value)
                } else {
                    StmtKind::SetElement { target, value }
                }
            }
            ast::StmtKind::Expr(expr) => match &expr.kind {
                ast::ExprKind::Unsafe(block) => self.unsafe_stmt(block, stmt.span),
                _ => StmtKind::Expr(self.statement_expr(expr)),
            },
            ast::StmtKind::Return(value) => {
                let want = Some(self.ret).filter(|&ret| ret != Type::Unit);
                let value = value.as_ref().map(|v| {
                    let v = self.value(v, want);
                    self.consume(v)
                });
                match &value {
                    Some(v) if self.ret == Type::Unit => self.diags.push(
                        Diagnostic::new(
                            "E0308",
                            v.span,
                            "this function does not return a value",
                            "unexpected value",
                        )
                        .help(format!(
                            "add `-> {}` after the parameters",
                            self.types.name(v.ty)
                        )),
                    ),
                    Some(v) => {
                        let ret = self.ret;
                        self.expect_type(v, ret, |d| d);
                        self.check_returned(v.ty, v.span);
                    }
                    None if !matches!(self.ret, Type::Unit | Type::Error) => {
                        self.diags.push(Diagnostic::new(
                            "E0308",
                            stmt.span,
                            "missing return value",
                            format!("this function returns {}", self.types.name(self.ret)),
                        ))
                    }
                    None => {}
                }
                StmtKind::Return(value)
            }
            ast::StmtKind::If(found) => self.if_stmt(found, stmt.span),
            ast::StmtKind::While { cond, body } => {
                let cond = self.condition(cond);
                let (body, breaks) = self.loop_body(body);
                StmtKind::While { cond, body, breaks }
            }
            ast::StmtKind::For {
                name,
                start,
                end,
                body,
            } => {
                let start = self.value(start, None);
                let end = self.value(end, None);
                self.expect_type(&start, Type::Int, |d| d);
                self.expect_type(&end, Type::Int, |d| d);
                self.scopes.push(HashMap::new());
                let local = self.declare(name, Type::Int, Binding::Loop).local;
                let (body, _) = self.loop_body(body);
                self.scopes.pop();
                StmtKind::For {
                    local,
                    start,
                    end,
                    body,
                }
            }
            ast::StmtKind::ForEach { names, items, body } => {
                let items = self.value(items, None);
                self.scopes.push(HashMap::new());
                let (key, item) = self.loop_variables(names, &items);
                let (body, _) = self.loop_body(body);
                self.scopes.pop();
                StmtKind::ForEach {
                    items,
                    key,
                    item,
                    body,
                }
            }
            ast::StmtKind::Scope { limit, body } => {
                let limit = limit.as_ref().map(|limit| {
                    let limit = self.value(limit, Some(Type::Int));
                    self.expect_type(&limit, Type::Int, |d| d);
                    limit
                });
                let word = Span {
                    end: stmt.span.start + "scope".len() as u32,
                    ..stmt.span
                };
                self.task_scopes.push((self.locals.len(), word));
                let body = self.block(body);
                self.task_scopes.pop();
                StmtKind::Scope { limit, body }
            }
            ast::StmtKind::Break | ast::StmtKind::Continue => {
                let breaks = matches!(stmt.kind, ast::StmtKind::Break);
                if let Some(has_break) = self.loops.last_mut() {
                    *has_break |= breaks;
                } else {
                    self.diags.push(Diagnostic::new(
                        "E0309",
                        stmt.span,
                        "not inside a loop",
                        "only valid in `while` and `for`",
                    ));
                }
                if breaks {
                    StmtKind::Break
                } else {
                    StmtKind::Continue
                }
            }
        };
        Some(Stmt {
            kind,
            span: stmt.span,
        })
    }

    /// Whether this call was written as a method of a List.
    fn is_of_list(&self, written: &ast::Expr, args: &[Arg]) -> bool {
        let (ast::ExprKind::MethodCall { base, .. }, Some(Arg::Value(first) | Arg::Mut(first))) =
            (&written.kind, args.first())
        else {
            return false;
        };
        first.span == base.span && matches!(first.ty, Type::List(_))
    }

    /// Checks an expression that stands as a statement of its own.
    pub fn statement_expr(&mut self, expr: &ast::Expr) -> Expr {
        if let ast::ExprKind::Match { value, arms } = &expr.kind {
            return self.match_expr(value, arms, None, true, expr.span);
        }
        let checked = self.expr(expr, None);
        let does_something = matches!(
            expr.kind,
            ast::ExprKind::Call { .. } | ast::ExprKind::Try(_) | ast::ExprKind::Spawn(_)
        ) || match checked.kind {
            ExprKind::Call(_, ref args) if self.is_of_list(expr, args) => checked.ty == Type::Unit,
            // Written like a method if the function is in another module.
            ExprKind::Call(..)
            | ExprKind::Wait(_)
            | ExprKind::WaitAtMost(..)
            | ExprKind::Cancel(_) => true,
            ExprKind::Method { on, .. } => on.acts(),
            // Waiting for a line is a reason as well.
            ExprKind::Native(func, _) => {
                !func.effects().is_empty() || func.can_wait() || checked.ty == Type::Unit
            }
            // If `connect` does not work, Godot says so itself.
            ExprKind::Godot(Asked::Call(_, func), _) => {
                checked.ty == Type::Unit || func.name == "connect"
            }
            // Some devices do something when they are read.
            ExprKind::Raw(op, _) => op.reaches().is_some() && op != RawOp::Allocate,
            _ => false,
        };
        if !does_something && checked.ty != Type::Error {
            self.diags.push(
                Diagnostic::new(
                    "E0307",
                    expr.span,
                    "this value is never used",
                    "computed and thrown away",
                )
                .help(match (checked.ty, &checked.kind) {
                    (Type::Func(_), _) => CALL,
                    (_, ExprKind::Godot(Asked::Call(..), _)) => {
                        "if the program does not need it, write `let _ = ...`"
                    }
                    _ => "store it with `let`, or `return` it",
                }),
            );
        } else if self.origin.is_none() && self.gives_result(&checked) {
            // Whether a type parameter happens to be a Result does not matter.
            let (message, label, help) = match checked.ty {
                Type::List(_) => (
                    "these Results are ignored",
                    "some may be errors",
                    "`wait_all_ok()` gives the first error; or write `let _ = ...`",
                ),
                _ => (
                    "this Result is ignored",
                    "it may be an error",
                    "pass the error on with `?`, handle it with `match`, or write `let _ = ...`",
                ),
            };
            self.diags
                .push(Diagnostic::new("E0326", expr.span, message, label).help(help));
        } else if let Some(result) = self.task_result(checked.ty)
            && self.enum_kind(result) == Some(EnumKind::Result)
            && self.origin.is_none()
        {
            self.diags.push(
                Diagnostic::new(
                    "E0326",
                    expr.span,
                    "the Result of this task is ignored",
                    "it may be an error",
                )
                .help("store the task with `let` and wait for it, or write `let _ = spawn ...`"),
            );
        }
        checked
    }

    /// True for a Result, and for an Option or List with some that tasks or a
    /// channel may give.
    fn gives_result(&self, expr: &Expr) -> bool {
        let ty = match (&expr.kind, expr.ty) {
            (
                ExprKind::WaitAtMost(..)
                | ExprKind::Method {
                    on: Method::Receive,
                    ..
                },
                ty,
            ) => self.payload(ty, 0),
            (
                ExprKind::Method {
                    on: Method::WaitAll,
                    ..
                },
                Type::List(id),
            ) => Some(self.types.lists[id].item),
            (_, ty) => Some(ty),
        };
        ty.is_some_and(|ty| self.enum_kind(ty) == Some(EnumKind::Result))
    }

    pub fn condition(&mut self, cond: &ast::Expr) -> Expr {
        let cond = self.value(cond, None);
        self.expect_type(&cond, Type::Bool, |d| d);
        cond
    }

    /// Reports an error unless `expr` has type `want`.
    pub fn expect_type(
        &mut self,
        expr: &Expr,
        want: Type,
        extra: impl FnOnce(Diagnostic) -> Diagnostic,
    ) {
        if expr.ty == want || expr.ty == Type::Error || want == Type::Error {
            return;
        }
        let (want_name, name) = (self.types.name(want), self.types.name(expr.ty));
        let mut diag = Diagnostic::new(
            "E0310",
            expr.span,
            format!("expected {want_name}, found {name}"),
            format!("this is {name}"),
        );
        let help = conversion_help(expr, want).or_else(|| self.wrapping_help(expr, want));
        let help = help.or_else(|| {
            let is_text = expr.ty == Type::String && Some(want) == self.types.query();
            let help = "a query is written as `sql\"...\"`, in which no value can change it";
            is_text.then(|| help.to_string())
        });
        let help = help.or_else(|| {
            let waits = self.task_result(expr.ty) == Some(want);
            waits.then(|| "get the result with `.wait()`".to_string())
        });
        let help = help.or_else(|| {
            let item = |ty| match ty {
                Type::List(id) => Some(self.types.lists[id].item),
                _ => None,
            };
            let result = item(expr.ty).and_then(|ty| self.task_result(ty));
            let waits = result.is_some() && result == item(want);
            waits.then(|| "get the results with `.wait_all()`".to_string())
        });
        let help = help.or_else(|| {
            let shown = want == Type::String && self.types.allows(expr.ty, Constraint::Text);
            shown.then(|| "convert it with `to_string(...)`".to_string())
        });
        let help = help.or_else(|| match (expr.ty, want) {
            (Type::Named(_), Type::Int) => Some("`to_int(...)` gives its number".to_string()),
            (Type::Int, Type::Named(kind)) => Some(match self.types.example(kind) {
                Some(one) => format!("use one with a name, such as `{one}`; `{want_name}.from(...)` makes one out of any number"),
                None => format!("`{want_name}.from(...)` makes one out of a number"),
            }),
            (Type::Func(found), Type::Func(want)) => {
                let types = |id: FuncTypeId| {
                    let FuncType { params, ret, .. } = &self.types.functions[id];
                    params.iter().map(|&(_, ty)| ty).chain([*ret])
                };
                let same = types(found).eq(types(want));
                same.then(|| "`mut` and `take` have to be the same, too".to_string())
            }
            (Type::Func(_), _) => Some(CALL.to_string()),
            _ => None,
        });
        let help = help.or_else(|| {
            matches!(want, Type::Param(_))
                .then(|| format!("`{want_name}` can be a different type in each call"))
        });
        if let Some(help) = help {
            diag = diag.help(help);
        }
        // As with two copies of a package.
        if want_name == name
            && let Some((expected, found)) = self.types.apart(want, expr.ty)
        {
            diag = diag
                .note(expected, "expected this type")
                .note(found, "found this one, with the same name");
        }
        self.diags.push(extra(diag));
    }

    fn variable_named(&mut self, name: &Ident) -> Option<(Place, Type)> {
        let found = self.lookup(&name.name).map(|named| match named {
            Named::Alias(id) => {
                let alias = &self.aliases[id];
                (alias.place.clone(), alias.ty)
            }
            Named::Local(local) => {
                let place = Place {
                    local,
                    path: Vec::new(),
                    alias: None,
                };
                (place, self.locals[local].ty)
            }
        });
        if let Some((place, _)) = &found {
            self.used.insert(place.local);
        }
        found
    }

    /// The same, where it is a mistake if there is none.
    fn variable(&mut self, name: &Ident) -> Option<(Place, Type)> {
        let found = self.variable_named(name);
        if found.is_none() {
            let mut diag = Diagnostic::new(
                "E0311",
                name.span,
                format!("unknown variable `{}`", name.name),
                "not defined here",
            );
            if name.name == "self" {
                diag = diag.help(
                    "only methods have it: functions in a struct or enum that start with `self`, \
                     as in `fn total(self)`",
                );
            } else if self.is_function(&name.name) {
                let is_in_c = self.signature(name).is_some_and(|(_, func)| func.in_c);
                let what = if is_in_c {
                    "in C"
                } else {
                    "a part of the language"
                };
                diag.message = format!("`{}` is {what}, not a value", name.name);
                diag.label = "cannot be used here".to_string();
                diag = diag.help(format!(
                    "to call the function, write `{}(...)`; {PASS_ON}",
                    name.name
                ));
            } else if let Some(Type::Enum(_)) = self.types.declared(&name.name) {
                diag = diag.help(format!("name one of its variants: `{}.Variant`", name.name));
            } else if self.types.imported(&name.name).is_some() {
                diag = diag.help(format!(
                    "this is a module; use something in it, as in `{}.name`",
                    name.name
                ));
            } else if let Some(Type::Trait(_)) = self.types.declared(&name.name) {
                diag = diag.help("this is a trait, which has no values".to_string());
            } else if self.types.declared(&name.name).is_some() {
                diag = diag.help(format!(
                    "to make a struct, write `{0} {{ ... }}`, or `({0} {{ ... }})` in a condition",
                    name.name
                ));
            } else if let Some(help) = other_name(&name.name) {
                diag = diag.help(help);
            } else if ["Math", "math"].contains(&name.name.as_str()) {
                diag = diag.help(
                    "a Float has its functions as methods, as in `x.sqrt()`, and there is `Float.PI`",
                );
            } else {
                let names = self.scopes.iter().flat_map(|s| s.keys());
                let names = names.map(String::as_str);
                let names = names.chain(self.types.declared_names());
                let names = names.chain(self.constants.names(self.types.module, false));
                let names = names.chain(VECTORS.iter().map(|&(known, _)| known));
                if let Some(similar) = closest(&name.name, names) {
                    diag = diag.help(format!("did you mean `{similar}`?"));
                }
            }
            self.diags.push(diag);
        }
        found
    }

    fn is_function(&self, name: &str) -> bool {
        BUILTINS.contains(&name) || self.ids.contains_key(&(self.types.module, name))
    }

    /// Checks an expression that has to produce a value.
    ///
    /// `want` is the type the surroundings ask for, if they do. It only settles
    /// what the expression leaves open, such as the type of `None`; the caller
    /// still has to compare the result with it.
    pub fn value(&mut self, expr: &ast::Expr, want: Option<Type>) -> Expr {
        let mut checked = self.expr(expr, want);
        if checked.ty == Type::Unit {
            self.diags.push(Diagnostic::new(
                "E0312",
                expr.span,
                "this call does not return a value",
                "a value is needed here",
            ));
            checked.ty = Type::Error;
        }
        match want {
            Some(want) => self.types.raised(checked, want),
            None => checked,
        }
    }

    pub fn expr(&mut self, expr: &ast::Expr, want: Option<Type>) -> Expr {
        let span = expr.span;
        let (kind, ty) = match &expr.kind {
            ast::ExprKind::Int(n) => return self.whole_number((*n).into(), want, span),
            ast::ExprKind::LargeInt(n) => return self.whole_number((*n).into(), want, span),
            ast::ExprKind::Float(f) => return self.float_number(*f, want, span),
            ast::ExprKind::Decimal(d) => (ExprKind::Decimal(*d), Type::Decimal),
            ast::ExprKind::Bool(b) => (ExprKind::Bool(*b), Type::Bool),
            ast::ExprKind::Str(parts) => (self.string(parts, span), Type::String),
            ast::ExprKind::Name(name) => {
                let name = Ident {
                    name: name.clone(),
                    span,
                };
                if self.is_builtin_variant(&name) {
                    return self.builtin_variant(&name, &[], want, span);
                }
                if let Some(value) = self.own_constant(&name) {
                    return value;
                }
                if let Some(func) = self.function_named(expr) {
                    return self.function_wanted(func, want, span);
                }
                match self.variable(&name) {
                    Some((place, ty)) => (ExprKind::Place(place), ty),
                    None => return error(span),
                }
            }
            ast::ExprKind::Unary(op, operand) => {
                let want = want.filter(|_| *op != UnOp::Not && is_open(operand));
                let operand = self.value(operand, want);
                if *op == UnOp::BitNot && operand.ty.whole().is_none() {
                    self.no_bits(op.symbol(), &operand);
                    return error(span);
                }
                if let (UnOp::Neg, Type::Small(of)) = (op, operand.ty)
                    && !of.has_sign()
                {
                    let message = format!(
                        "the opposite of {} does not fit into one",
                        of.with_article()
                    );
                    let label = "this is never below 0";
                    let help = "convert it first, as in `-to_int(...)`";
                    let diag = Diagnostic::new("E0313", operand.span, message, label);
                    self.diags.push(diag.help(help));
                    return error(span);
                }
                if *op == UnOp::Neg
                    && let Some(size) = self.types.vector(operand.ty)
                {
                    return self.call_vectors("neg", size, operand.ty, vec![operand], span);
                }
                let valid = match op {
                    UnOp::BitNot => true,
                    UnOp::Neg => {
                        operand.ty == Type::Duration
                            || self.types.allows(operand.ty, Constraint::Number)
                    }
                    UnOp::Not => operand.ty == Type::Bool,
                };
                if !valid {
                    if operand.ty != Type::Error {
                        let symbol = op.symbol();
                        let wants = match op {
                            UnOp::Not => "a Bool",
                            _ => "a number",
                        };
                        let mut diag = Diagnostic::new(
                            "E0313",
                            operand.span,
                            format!("`{symbol}` needs {wants}"),
                            format!("this is {}", self.types.name(operand.ty)),
                        );
                        let help = self.types.constraint_help(operand.ty, Constraint::Number);
                        if let Some(help) = help.filter(|_| *op == UnOp::Neg) {
                            diag = diag.help(help);
                        }
                        self.diags.push(diag);
                    }
                    return error(span);
                }
                let ty = operand.ty;
                (ExprKind::Unary(*op, Box::new(operand)), ty)
            }
            ast::ExprKind::Binary(op, left, right) => {
                let (left, right) = self.both_sides(*op, left, right, want);
                return self.binary(*op, left, right, span);
            }
            ast::ExprKind::Call { name, args } if self.is_builtin_variant(name) => {
                return self.builtin_variant(name, args, want, span);
            }
            ast::ExprKind::Call { name, args } => return self.call(name, args, want, span),
            ast::ExprKind::CallValue { func, args } => {
                let func = self.value(func, None);
                let name = self.name_of_value(&func);
                return self.call_value(func, &name, args, span);
            }
            ast::ExprKind::MethodCall { base, name, args } => {
                if self.names_channel(base) {
                    return self.on_channel(name, Some(args), want, span);
                }
                if self.names_array(base) {
                    return self.on_array(name, Some(args), want, span);
                }
                if let Some(outside) = self.names_outside(base) {
                    return self.on_outside(outside, name, Some(args), span);
                }
                if let Some(ty) = self.type_used(base) {
                    return self.on_type(ty, name, Some(args), want, span);
                }
                if let Some((module, index)) = self.module_named(base) {
                    let func = self.signature_in(index, &name.name);
                    if let Some(func) = func.filter(|(_, func)| func.public) {
                        return self.call_declared(func, name, None, args, want, span);
                    }
                    let at = base.span.to(name.span);
                    if let Some(func) = self.shared_constant(index, name, at)
                        && let Type::Func(_) = func.ty
                    {
                        return self.call_value(func, name, args, span);
                    }
                    for arg in args {
                        self.value(&arg.expr, None);
                    }
                    return self.not_in_module(&module, index, name, true);
                }
                let before = self.diags.len();
                let value = self.value(base, None);
                let result = self.method(value, name, args, want, span);
                self.suggest_module(base, name, before);
                return result;
            }
            ast::ExprKind::Index { base, key } => {
                let name = match &base.kind {
                    ast::ExprKind::Name(name) => Some(name.as_str()),
                    _ => None,
                };
                let base = self.value(base, None);
                return self.element(base, name, key, span);
            }
            ast::ExprKind::List(items) => return self.list(items, want, span),
            ast::ExprKind::Map(entries) => return self.map(entries, want, span),
            ast::ExprKind::Try(inner) => return self.try_expr(inner, want, span),
            ast::ExprKind::Spawn(call) => return self.spawn(call, want, span),
            ast::ExprKind::Match { value, arms } => {
                return self.match_expr(value, arms, want, false, span);
            }
            ast::ExprKind::If(found) => return self.if_expr(found, want, span),
            ast::ExprKind::Unsafe(block) => return self.unsafe_value(block, want, span),
            ast::ExprKind::Field { base, name } => {
                if self.names_channel(base) {
                    return self.on_channel(name, None, want, span);
                }
                if self.names_array(base) {
                    return self.on_array(name, None, want, span);
                }
                if let Some(outside) = self.names_outside(base) {
                    return self.on_outside(outside, name, None, span);
                }
                if let Some(func) = self.function_named(expr) {
                    return self.function_wanted(func, want, span);
                }
                if let Some(ty) = self.type_used(base) {
                    return self.on_type(ty, name, None, want, span);
                }
                if let Some((module, index)) = self.module_named(base) {
                    if let Some(value) = self.shared_constant(index, name, span) {
                        return value;
                    }
                    if let Some(value) = self.types.godot_number(index, &name.name, span) {
                        return value;
                    }
                    return self.not_in_module(&module, index, name, false);
                }
                let before = self.diags.len();
                let value = self.value(base, None);
                let result = self.field(value, name, span);
                self.suggest_module(base, name, before);
                return result;
            }
            ast::ExprKind::Struct { name, fields } => {
                return self.struct_value(name, fields, want, span);
            }
        };
        Expr { kind, ty, span }
    }

    fn string(&mut self, parts: &[ast::StrPart], span: Span) -> ExprKind {
        if let [ast::StrPart::Text(text)] = parts {
            return ExprKind::Str(text.clone());
        }
        ExprKind::Format(
            parts
                .iter()
                .map(|part| match part {
                    ast::StrPart::Text(text) => Expr {
                        kind: ExprKind::Str(text.clone()),
                        ty: Type::String,
                        span,
                    },
                    ast::StrPart::Expr(expr) => {
                        let value = self.value(expr, None);
                        self.printable(value)
                    }
                })
                .collect(),
        )
    }

    fn binary(&mut self, op: BinOp, left: Expr, right: Expr, span: Span) -> Expr {
        use BinOp::*;
        if left.ty == Type::Error || right.ty == Type::Error {
            return error(span);
        }
        let (left, right) = self.types.side_by_side(left, right);
        let ty = left.ty;
        match time_arithmetic(op, ty, right.ty) {
            Some((Some(func), ty)) => {
                let kind = ExprKind::Native(func, vec![left, right]);
                return Expr { kind, ty, span };
            }
            Some((None, ty)) => {
                let kind = ExprKind::Binary(op, Box::new(left), Box::new(right));
                return Expr { kind, ty, span };
            }
            None => {}
        }
        if let Some((name, size, ty)) = vectors::operator(op, ty, right.ty, self.types) {
            return self.call_vectors(name, size, ty, vec![left, right], span);
        }
        let (left, right) = match self.joined(op, left, right, span) {
            Ok(joined) => return joined,
            Err(sides) => *sides,
        };
        let (left, right) = match op {
            Eq | Ne if ty == right.ty => (self.compared(left), self.compared(right)),
            _ => (left, right),
        };
        let ty = left.ty;
        if op.is_bits() {
            let mut sides = [&left, &right].into_iter();
            if let Some(side) = sides.find(|side| side.ty.whole().is_none()) {
                self.no_bits(op.symbol(), side);
                return error(span);
            }
        }
        if op.is_shift() && right.ty != Type::Int {
            self.expect_type(&right, Type::Int, |diag| diag);
            return error(span);
        }
        let is_number = self.types.allows(ty, Constraint::Number);
        let result = match op {
            _ if op.is_shift() => Some(ty),
            _ if ty != right.ty => None,
            BitAnd | BitOr | BitXor => Some(ty),
            Add if ty == Type::String => {
                return Expr {
                    kind: ExprKind::Format(vec![left, right]),
                    ty,
                    span,
                };
            }
            Add if ty == Type::Bytes => {
                let kind = ExprKind::Native(Native::AddBytes, vec![left, right]);
                return Expr { kind, ty, span };
            }
            Add if Some(ty) == self.types.query() => {
                let kind = ExprKind::Call(
                    self.join_queries(span),
                    vec![left, right].into_iter().map(Arg::Value).collect(),
                );
                return Expr { kind, ty, span };
            }
            Add | Sub | Mul | Div | Rem if is_number => Some(ty),
            Lt | Le | Gt | Ge if self.types.allows(ty, Constraint::Sortable) => Some(Type::Bool),
            Eq | Ne if self.types.allows(ty, Constraint::Equal) => Some(Type::Bool),
            And | Or if ty == Type::Bool => Some(Type::Bool),
            _ => None,
        };
        let Some(result) = result else {
            let (left_name, right_name) = (self.types.name(ty), self.types.name(right.ty));
            let mut diag = Diagnostic::new(
                "E0313",
                right.span,
                format!(
                    "`{}` cannot be used on {left_name} and {right_name}",
                    op.symbol(),
                ),
                format!("this is {right_name}"),
            )
            .note(left.span, format!("this is {left_name}"));
            let waits = |ty| self.task_result(ty).is_some();
            let help = if waits(ty) || waits(right.ty) {
                Some("get the result first, with `.wait()`".to_string())
            } else if let (Type::Param(_), true) = (ty, ty == right.ty) {
                match op {
                    And | Or => None,
                    Eq | Ne => self.types.constraint_help(ty, Constraint::Equal),
                    Lt | Le | Gt | Ge => self.types.constraint_help(ty, Constraint::Sortable),
                    _ => self.types.constraint_help(ty, Constraint::Number),
                }
            } else if let Some(help) = time_help(op, ty, right.ty) {
                Some(help.to_string())
            } else if let Some(help) = vectors::help(op, &left, &right, self.types) {
                Some(help)
            } else if op == Add && [ty, right.ty].map(Some).contains(&self.types.query()) {
                Some("a query can only be joined to another `sql\"...\"`, in which `${...}` stands for a value".to_string())
            } else if let (Type::Bytes, Type::String) | (Type::String, Type::Bytes) = (ty, right.ty)
                && matches!(op, Add | Eq | Ne)
            {
                Some("`.to_bytes()` gives the bytes of a text".to_string())
            } else if op == Add && (ty == Type::String || right.ty == Type::String) {
                Some("to build text from other values, write \"${value}\"".to_string())
            } else if matches!((ty, right.ty), (Type::Struct(a), Type::Struct(b)) if a == b) {
                let name = self.types.base_name(ty);
                Some(match op {
                    Eq | Ne if self.types.could_be_plain(ty) => {
                        format!("give the type this trait: `struct {name}: Plain`")
                    }
                    Eq | Ne => "only structs that are `Plain` have `==`; compare the fields that \
                                matter"
                        .to_string(),
                    _ => "structs have no operators, except `==` and `!=` if they are `Plain`; \
                          use their fields"
                        .to_string(),
                })
            } else if matches!((ty, right.ty), (Type::Enum(a), Type::Enum(b)) if a == b) {
                Some("use `match` to look at the values inside".to_string())
            } else if matches!(ty, Type::List(_) | Type::Map(_)) && ty == right.ty {
                Some("lists and maps have no operators; use a loop".to_string())
            } else if matches!(ty, Type::Array(_)) && ty == right.ty {
                Some(match op {
                    Eq | Ne => {
                        "this works if the elements have `==`; compare what matters in a loop"
                            .to_string()
                    }
                    _ => "arrays have no operators, except `==` and `!=`; use a loop".to_string(),
                })
            } else {
                sides_help(&left, &right)
            };
            if let Some(help) = help {
                diag = diag.help(help);
            }
            self.diags.push(diag);
            return error(span);
        };
        Expr {
            kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
            ty: result,
            span,
        }
    }

    /// The function that puts two queries together.
    fn join_queries(&mut self, span: Span) -> FuncId {
        let name = Ident {
            name: "%sql.join".to_string(),
            span,
        };
        // It is there if the type is.
        let func = self.signature(&name);
        func.map_or(0, |(index, _)| {
            self.function_for(index, Vec::new(), &name, span)
        })
    }

    /// Checks that a place may be changed. `text` is how the source refers to it
    /// or to the element of it that changes.
    pub fn check_mutable(&mut self, place: &Place, text: &str, span: Span, label: &str) {
        if let Some(id) = place.alias {
            let alias = &self.aliases[id];
            let name = &alias.name;
            self.diags.push(
                Diagnostic::new("E0306", span, format!("cannot change `{text}`"), label)
                    .note(alias.span, "part of the matched value")
                    .help(format!("take it out first: `var {name} = {name}`")),
            );
            return;
        }
        self.check_stays(place.local, text, span);
        let local = &self.locals[place.local];
        let name = &local.name;
        let ty = self.types.name(local.ty);
        let (note, help) = match local.binding {
            Binding::Var | Binding::Param(Mode::Mut) => return,
            // `Item` has no name, so it cannot be reached.
            Binding::Let | Binding::Item => (
                "not declared with `var`",
                format!("declare it with `var {name}` to allow this"),
            ),
            Binding::Loop => (
                "set by the loop",
                match self.types.moves(local.ty) {
                    true => format!("change a copy: `var changed = copy({name})`"),
                    false => format!("copy it into a variable first: `var n = {name}`"),
                },
            ),
            Binding::Received => (
                "set by the loop",
                format!("start the loop with `var {name} = {name}`"),
            ),
            Binding::Param(Mode::Read) if name == "self" => (
                "a method only reads its value unless marked",
                "write `mut self` to change the value it is called on".to_string(),
            ),
            Binding::Param(Mode::Take) if name == "self" => (
                "taken, but not declared as a variable",
                "start the function with `var changed = self`".to_string(),
            ),
            Binding::Param(Mode::Read) => (
                "a parameter is only for reading unless marked",
                format!("write `{name}: mut {ty}` to change the caller's variable"),
            ),
            Binding::Param(Mode::Take) => (
                "taken, but not declared as a variable",
                format!("start the function with `var {name} = {name}`"),
            ),
        };
        self.diags.push(
            Diagnostic::new("E0306", span, format!("cannot change `{text}`"), label)
                .note(local.span, note)
                .help(help),
        );
    }

    /// Marks a value as given away. If it `moves`, it is taken out of its place,
    /// which is only allowed if this function owns the variable.
    pub fn consume(&mut self, expr: Expr) -> Expr {
        if !self.types.moves(expr.ty) {
            return expr;
        }
        let ExprKind::Place(place) = &expr.kind else {
            if expr.is_borrowed() {
                let (message, mut help) = match self.text(&expr) {
                    text if text.starts_with("...") => (
                        "cannot give away an element".to_string(),
                        "put `copy(...)` around it".to_string(),
                    ),
                    text => (
                        format!("cannot give away `{text}`"),
                        format!("use `copy({text})`"),
                    ),
                };
                if let Some(what) = self.types.only_one(expr.ty) {
                    help = take_out(what);
                } else if matches!(
                    &expr.kind,
                    ExprKind::Element(e) if e.path.is_empty() && !matches!(e.of.ty, Type::Array(_))
                ) {
                    help += ", or take it out with `remove`";
                }
                self.diags.push(
                    Diagnostic::new(
                        "E0320",
                        expr.span,
                        message,
                        "still belongs to the collection",
                    )
                    .help(help),
                );
            }
            return expr;
        };
        let local = &self.locals[place.local];
        if matches!(local.binding, Binding::Loop | Binding::Item) {
            let text = self.place_name(place);
            let mut diag = Diagnostic::new(
                "E0320",
                expr.span,
                format!("cannot give away `{text}`"),
                "it would be moved here",
            );
            if local.span != expr.span {
                diag = diag.note(local.span, "still belongs to the collection");
            }
            let help = match self.types.only_one(expr.ty) {
                Some(what) => take_out(what),
                None => format!("use `copy({text})`"),
            };
            self.diags.push(diag.help(help));
        }
        if let Binding::Param(mode @ (Mode::Read | Mode::Mut)) = local.binding {
            let text = self.place_name(place);
            let mut help = Vec::new();
            let only_one = self.types.only_one(expr.ty);
            if only_one.is_none() {
                help.push(format!("use `copy({text})`"));
            }
            // A `mut` parameter goes back to the caller, so `take` is no option.
            if mode == Mode::Read && local.name == "self" {
                help.push("declare the method with `take self`".to_string());
            } else if mode == Mode::Read {
                let ty = self.types.name(local.ty);
                help.push(format!(
                    "declare the parameter as `{}: take {ty}`",
                    local.name
                ));
            } else if let Some(what) = only_one {
                help.push(match what {
                    OnlyOne::Task => take_out(what),
                    OnlyOne::Transaction => {
                        "let the caller end it, or declare the parameter with `take`".to_string()
                    }
                });
            }
            self.diags.push(
                Diagnostic::new(
                    "E0320",
                    expr.span,
                    format!("cannot give away `{text}`"),
                    "it would be moved here",
                )
                .note(local.span, "still belongs to the caller")
                .help(help.join(", or ")),
            );
        }
        Expr {
            kind: ExprKind::Move(place.clone()),
            ..expr
        }
    }

    /// Reports an error if a value has no text form.
    pub fn printable(&mut self, expr: Expr) -> Expr {
        let by_vm = match self.enum_kind(expr.ty) {
            Some(EnumKind::Json) => Some(Native::JsonToString),
            Some(EnumKind::FileError) => Some(Native::FileErrorToString),
            _ => None,
        };
        if let Some(func) = by_vm {
            let span = expr.span;
            return Expr {
                kind: ExprKind::Native(func, vec![expr]),
                ty: Type::String,
                span,
            };
        }
        if let Type::Struct(_) | Type::Enum(_) = expr.ty
            && self.types.allows(expr.ty, Constraint::Text)
        {
            return self.text_form(expr);
        }
        if let Type::Param(param) = expr.ty {
            if self.types.allows(expr.ty, Constraint::Text) {
                let name = TO_STRING.to_string();
                self.note_use(What::Open { param, name }, expr.span);
                return expr;
            }
            let name = self.types.name(expr.ty);
            let mut diag = Diagnostic::new(
                "E0322",
                expr.span,
                format!("{name} may have no text form"),
                "cannot be shown",
            );
            if let Some(help) = self.types.constraint_help(expr.ty, Constraint::Text) {
                diag = diag.help(help);
            }
            self.diags.push(diag);
            return error(expr.span);
        }
        if Some(expr.ty) == self.types.query() {
            let message = "a query has no text form".to_string();
            self.diags.push(
                Diagnostic::new("E0322", expr.span, message, "cannot be shown")
                    .help("only a database can do something with it"),
            );
            return error(expr.span);
        }
        if let Type::Struct(id) = expr.ty {
            let mut fields = self.types.structs[id].fields.iter();
            let first = fields.find(|field| self.types.can_use(expr.ty, field));
            let show = first.map_or(String::new(), |field| {
                format!("show a field, such as `.{}`, or ", field.name)
            });
            self.diags.push(
                Diagnostic::new(
                    "E0322",
                    expr.span,
                    format!("{} has no text form", self.types.name(expr.ty)),
                    "cannot be shown",
                )
                .help(format!(
                    "{show}give the type a `fn to_string(self) -> String`"
                )),
            );
            return error(expr.span);
        }
        if let Type::List(_) | Type::Array(_) | Type::Map(_) = expr.ty {
            self.diags.push(
                Diagnostic::new(
                    "E0322",
                    expr.span,
                    format!("{} has no text form", self.types.name(expr.ty)),
                    "cannot be shown",
                )
                .help("show its elements in a loop"),
            );
            return error(expr.span);
        }
        if expr.ty == Type::Bytes {
            let message = "Bytes have no text form".to_string();
            self.diags.push(
                Diagnostic::new("E0322", expr.span, message, "cannot be shown").help(
                    "if they are a text, `.to_text()` gives it; `.len()` says how many they are",
                ),
            );
            return error(expr.span);
        }
        if let Type::Pointer(_) = expr.ty {
            let message = format!("{} has no text form", self.types.name(expr.ty));
            let diag = Diagnostic::new("E0322", expr.span, message, "cannot be shown");
            self.diags.push(
                diag.help("it is only the place of something; `.address()` gives the number"),
            );
            return error(expr.span);
        }
        if let Type::Func(_) = expr.ty {
            let message = format!("{} has no text form", self.types.name(expr.ty));
            let diag = Diagnostic::new("E0322", expr.span, message, "cannot be shown");
            self.diags.push(diag.help(CALL));
            return error(expr.span);
        }
        if let Type::Object(class) = expr.ty {
            let message = format!("{} has no text form", self.types.name(expr.ty));
            let diag = Diagnostic::new("E0322", expr.span, message, "cannot be shown");
            let name = ["get_name", "get_class"].into_iter();
            let mut name =
                name.filter(|name| cns_godot::Classes::all().function(class, name).is_some());
            self.diags.push(match name.next() {
                Some(name) => diag.help(format!("show something about it, such as `.{name}()`")),
                None => diag,
            });
            return error(expr.span);
        }
        if let Type::Named(_) | Type::Rid = expr.ty {
            let message = format!("{} has no text form", self.types.name(expr.ty));
            let diag = Diagnostic::new("E0322", expr.span, message, "cannot be shown");
            self.diags.push(match expr.ty {
                Type::Rid => {
                    diag.help("only Godot knows what it is; `.is_valid()` says whether it is there")
                }
                _ => diag.help("`to_int(...)` gives its number"),
            });
            return error(expr.span);
        }
        if let Type::Task(_) = expr.ty {
            let message = format!("{} has no text form", self.types.name(expr.ty));
            self.diags.push(
                Diagnostic::new("E0322", expr.span, message, "cannot be shown")
                    .help("show its result, which `.wait()` gives"),
            );
            return error(expr.span);
        }
        if let Type::Channel(_) = expr.ty {
            let message = format!("{} has no text form", self.types.name(expr.ty));
            self.diags.push(
                Diagnostic::new("E0322", expr.span, message, "cannot be shown")
                    .help("show the values that come out of it, in a loop or with `.receive()`"),
            );
            return error(expr.span);
        }
        if let Type::Enum(_) = expr.ty {
            self.diags.push(
                Diagnostic::new(
                    "E0322",
                    expr.span,
                    format!("{} has no text form", self.types.name(expr.ty)),
                    "cannot be shown",
                )
                .help(match self.types.declared_type(expr.ty) {
                    Some(_) => "give the type a `fn to_string(self) -> String`",
                    None => "use `match` to choose the text for each variant",
                }),
            );
            return error(expr.span);
        }
        expr
    }

    pub fn field(&mut self, base: Expr, name: &Ident, span: Span) -> Expr {
        let id = match base.ty {
            Type::Struct(id) => id,
            Type::Error => return error(span),
            _ => {
                let ty = self.types.name(base.ty);
                let mut diag = Diagnostic::new(
                    "E0316",
                    name.span,
                    format!("{ty} has no fields"),
                    "not a field",
                )
                .note(base.span, format!("this is {ty}"));
                if let Type::Param(id) = base.ty {
                    diag = diag.help(match self.types.is_self(id) {
                        true => format!(
                            "a trait only knows its own functions; add one such as \
                             `fn {}(self)`",
                            name.name
                        ),
                        false => "ask for a trait with a method that gives this".to_string(),
                    });
                } else if let Some(call) = method_call(base.ty, &name.name, self.types) {
                    diag = diag.help(format!("this is a method: write `.{call}`"));
                } else if self.types.is_json(base.ty) {
                    let help = format!("`.get(\"{}\")` gives an Option with that field", name.name);
                    diag = diag.help(help);
                } else if let Type::Object(class) = base.ty
                    && let Some(help) = godot::field_help(class, &name.name)
                {
                    diag = diag.help(help);
                }
                if self.task_result(base.ty).is_some() {
                    diag = diag.help("get the result first, with `.wait()`");
                }
                let has_method = match base.ty {
                    Type::List(_) | Type::Array(_) | Type::Map(_) | Type::String | Type::Bytes => {
                        true
                    }
                    Type::Channel(_) => is_channel_method(&name.name),
                    _ => false,
                };
                if has_method {
                    diag = diag.help(format!("to call a method, write `.{}()`", name.name));
                }
                self.diags.push(diag);
                return error(span);
            }
        };
        let before = self.diags.len();
        let Some(index) = self.field_index(id, name) else {
            let declared = self.types.declared_type(base.ty);
            let method = declared.and_then(|ty| self.member(ty, &name.name));
            if method.is_some_and(|(_, func)| func.has_self) {
                for diag in &mut self.diags[before..] {
                    diag.help = Some(format!("to call the method, write `.{}()`", name.name));
                }
            }
            return error(span);
        };
        let field = &self.types.structs[id].fields[index];
        if let Some(declared) = field.private
            && !self.types.can_use(base.ty, field)
        {
            self.private_field(base.ty, name, declared);
            return error(span);
        }
        let ty = field.ty;
        if ty == Type::Error {
            return error(span);
        }
        let kind = match base.kind {
            ExprKind::Place(mut place) => {
                place.path.push(Step::Field(index));
                ExprKind::Place(place)
            }
            ExprKind::Element(mut element) => {
                element.path.push(Step::Field(index));
                ExprKind::Element(element)
            }
            _ => ExprKind::Field(Box::new(base), index),
        };
        Expr { kind, ty, span }
    }

    /// Reports that another module uses a private field.
    fn private_field(&mut self, ty: Type, name: &Ident, declared: Span) {
        let path = self.types.home(ty).map_or("", |home| self.types.path(home));
        let methods = self.types.declared_type(ty);
        let methods = methods.map_or(Vec::new(), |ty| self.member_names(ty, true));
        let help = match methods.is_empty() {
            true => format!(
                "add a `pub` method for this to `{}`",
                self.types.base_name(ty)
            ),
            false => format!("use its methods: {}", methods.join(", ")),
        };
        self.diags.push(
            Diagnostic::new(
                "E0338",
                name.span,
                format!("`{}` is private to `{path}`", name.name),
                "not for other modules",
            )
            .note(declared, "marked with `private`")
            .help(help),
        );
    }

    /// Reports that another module makes a struct that has a private field.
    fn private_struct(&mut self, ty: Type, name: &Path, field: &str, declared: Span) {
        let functions = self.member_names(ty, false);
        let help = match functions.is_empty() {
            true => format!("add a `pub` function to `{name}` that makes one"),
            false => {
                let calls = functions.iter().map(|func| format!("`{name}.{func}(...)`"));
                format!("use {}", calls.collect::<Vec<_>>().join(" or "))
            }
        };
        self.diags.push(
            Diagnostic::new(
                "E0338",
                name.span(),
                format!("`{name}` cannot be made here, because `{field}` is private"),
                "only its own file can do this",
            )
            .note(declared, "marked with `private`")
            .help(help),
        );
    }

    fn field_index(&mut self, id: StructId, name: &Ident) -> Option<usize> {
        let fields = &self.types.structs[id].fields;
        let index = fields.iter().position(|field| field.name == name.name);
        if index.is_none() {
            let ty = Type::Struct(id);
            let names = || {
                let fields = fields.iter();
                let fields = fields.filter(|field| self.types.can_use(ty, field));
                fields.map(|field| field.name.as_str())
            };
            let help = match closest(&name.name, names()) {
                Some(similar) => format!("did you mean `{similar}`?"),
                None if names().next().is_none() => "all its fields are private".to_string(),
                None => format!("its fields: {}", names().collect::<Vec<_>>().join(", ")),
            };
            let ty = self.types.name(ty);
            self.diags.push(
                Diagnostic::new(
                    "E0316",
                    name.span,
                    format!("{ty} has no field `{}`", name.name),
                    "unknown field",
                )
                .help(help),
            );
        }
        index
    }

    fn struct_value(
        &mut self,
        name: &Path,
        fields: &[(Ident, ast::Expr)],
        want: Option<Type>,
        span: Span,
    ) -> Expr {
        let Some(Type::Struct(id)) = self.types.at_path(name) else {
            self.diags.push(self.types.unknown_struct(name));
            for (_, value) in fields {
                self.value(value, None);
            }
            return error(span);
        };
        let declared = Type::Struct(id);
        if self.types.is_in_c(declared) {
            let at = name.span();
            self.types.check_known(declared, at, self.diags);
            return error(span);
        }
        let expected: Vec<Type> = self.types.structs[id].fields.iter().map(|f| f.ty).collect();
        let mut given: Vec<Option<Span>> = vec![None; expected.len()];
        let mut found = Found::new(self.types.own_params(declared));
        if let Some(want) = want {
            self.types.learn(declared, want, &mut found);
        }
        let mut hidden = self.types.structs[id].fields.iter();
        let hidden = hidden.find(|field| !self.types.can_use(declared, field));
        let hidden = hidden.and_then(|field| Some((field.name.clone(), field.private?)));
        let is_hidden = hidden.is_some();
        if let Some((field, at)) = hidden {
            self.private_struct(declared, name, &field, at);
        }
        let before = self.diags.len();
        let indexes = fields.iter().map(|(field, _)| self.field_index(id, field));
        let indexes: Vec<Option<usize>> = indexes.collect();
        let places = indexes.iter().map(|index| index.map(|i| expected[i]));
        let checked: Vec<_> = fields.iter().map(|(_, value)| value).zip(places).collect();
        let checked = self.infer(&checked, None, &mut found);
        let failed = checked.iter().any(|value| value.ty == Type::Error);
        let mut values = Vec::new();
        for ((value, index), (field, _)) in checked.into_iter().zip(indexes).zip(fields) {
            let value = self.consume(value);
            let Some(index) = index else { continue };
            if let Some(first) = given[index].replace(field.span) {
                self.diags.push(twice("field", field, first));
            }
            let want = expected[index];
            let want = self.types.replace(want, &found, value.span, self.diags);
            self.expect_type(&value, want, |d| d);
            values.push((index, value));
        }
        let fields = &self.types.structs[id].fields;
        let missing: Vec<String> = fields
            .iter()
            .zip(&given)
            .filter(|(_, given)| given.is_none())
            .map(|(field, _)| format!("`{}`", field.name))
            .collect();
        // A struct that cannot be made here was reported as a whole.
        if !missing.is_empty() && !is_hidden {
            self.diags.push(Diagnostic::new(
                "E0317",
                name.span(),
                format!("missing {} in {name}", missing.join(", ")),
                "every field needs a value",
            ));
        }
        let reported = failed || is_hidden || self.diags.len() > before;
        let ty = self.complete(declared, &found, &name.to_string(), reported, span);
        Expr {
            kind: ExprKind::Struct(values),
            ty,
            span,
        }
    }

    fn call(&mut self, name: &Ident, args: &[ast::Arg], want: Option<Type>, span: Span) -> Expr {
        if let Some(does) = self.converts(name) {
            return self.convert(does, name, args, want, span);
        }
        if let Some(func) = self.signature(name) {
            return self.call_declared(func, name, None, args, want, span);
        }
        let func = match self.variable_named(name) {
            Some((place, ty)) => Some(Expr {
                kind: ExprKind::Place(place),
                ty,
                span: name.span,
            }),
            None => self.own_constant(name),
        };
        if let Some(func) = func
            && let Type::Func(_) | Type::Error = func.ty
        {
            return self.call_value(func, name, args, span);
        }
        let values = args.iter().map(|arg| self.value(&arg.expr, None));
        let mut values: Vec<Expr> = values.collect();

        if self.lookup(&name.name).is_some() {
            self.diags.push(Diagnostic::new(
                "E0314",
                name.span,
                format!("`{}` is a variable, not a function", name.name),
                "cannot be called",
            ));
            return error(span);
        }

        if BUILTINS.contains(&name.name.as_str()) {
            if !self.check_arg_count(name, args.len(), 1, None) {
                return error(span);
            }
            let arg = values.remove(0);
            if args[0].mutable {
                self.not_changed(name, arg.span, None);
            }
            if arg.ty == Type::Error {
                return error(span);
            }
            return self.builtin(&name.name, arg, span);
        }

        let mut diag = Diagnostic::new(
            "E0311",
            name.span,
            format!("unknown function `{}`", name.name),
            "not defined",
        );
        let ids = self.ids.keys();
        let own = ids.filter(|(module, _)| *module == self.types.module);
        let names = own
            .map(|(_, name)| name)
            .filter(|name| !name.starts_with(HIDDEN))
            .chain(BUILTINS)
            .chain(BUILTIN_VARIANTS);
        let method = values.first().and_then(|value| {
            let call = method_call(value.ty, &name.name, self.types);
            let call = call.map(|call| format!("write `value.{call}`"));
            call.or_else(|| float_help(value.ty, &name.name, self.types))
        });
        if self.constants.find(self.types.module, &name.name).is_some() {
            diag = diag.help("this is a constant; leave out the parentheses");
        } else if let Some(help) = method {
            diag = diag.help(help);
        } else if let Some(similar) = closest(&name.name, names.copied()) {
            diag = diag.help(format!("did you mean `{similar}`?"));
        }
        self.diags.push(diag);
        error(span)
    }

    /// In a program that uses `std/bare`, a function there decides who shows the text.
    fn print(&mut self, arg: Expr, span: Span) -> ExprKind {
        let module = self.types.bare;
        let module = module.filter(|&module| module != self.types.module);
        let Some((show, _)) = module.and_then(|module| self.signature_in(module, "show")) else {
            return ExprKind::Print(Box::new(arg));
        };
        let text = Expr {
            span: arg.span,
            ty: Type::String,
            kind: ExprKind::Format(vec![arg]),
        };
        let name = Ident {
            name: "print".to_string(),
            span,
        };
        let show = self.function_for(show, Vec::new(), &name, span);
        ExprKind::Call(show, vec![Arg::Value(text)])
    }

    fn builtin(&mut self, name: &str, arg: Expr, span: Span) -> Expr {
        if let Some(to) = conversion(name) {
            return self.number_as(to, arg, span);
        }
        let (kind, ty) = match name {
            "print" => {
                let arg = self.printable(arg);
                (self.print(arg, span), Type::Unit)
            }
            "to_string" => {
                let arg = self.printable(arg);
                (ExprKind::Format(vec![arg]), Type::String)
            }
            "copy" => {
                let ty = arg.ty;
                if !self.check_copied(ty, arg.span) {
                    return error(span);
                }
                (ExprKind::Copy(Box::new(arg)), ty)
            }
            "sleep" => {
                self.expect_type(&arg, Type::Duration, |d| d);
                (ExprKind::Sleep(Box::new(arg)), Type::Unit)
            }
            "assert" => {
                self.expect_type(&arg, Type::Bool, |d| d);
                (ExprKind::Assert(Box::new(arg)), Type::Unit)
            }
            _ => unreachable!("{name} is not in BUILTINS"),
        };
        Expr { kind, ty, span }
    }

    /// Checks one argument against how its parameter is declared.
    pub fn arg(
        &mut self,
        func: &Ident,
        value: Expr,
        marked: bool,
        mode: Mode,
        defined: Option<Span>,
    ) -> Arg {
        let noted = |diag: Diagnostic| match defined {
            Some(defined) => diag.note(defined, "function defined here"),
            None => diag,
        };
        if mode != Mode::Mut {
            if marked {
                self.not_changed(func, value.span, defined);
            }
            return Arg::Value(match mode {
                Mode::Take => self.consume(value),
                _ => value,
            });
        }
        let Some(place) = value.root() else {
            if value.ty != Type::Error {
                self.diags.push(noted(
                    Diagnostic::new(
                        "E0319",
                        value.span,
                        format!("`{}` needs a variable to change", func.name),
                        "this is only a value",
                    )
                    .help("store it with `var` first"),
                ));
            }
            return Arg::Value(value);
        };
        let text = self.text(&value);
        if marked {
            self.check_mutable(place, &text, value.span, "may be changed by this call");
        } else {
            self.diags.push(noted(
                Diagnostic::new(
                    "E0319",
                    value.span,
                    format!("`{}` may change `{text}`", func.name),
                    "not marked with `mut`",
                )
                .help(format!("write `mut {text}` to show that it can change")),
            ));
        }
        Arg::Mut(value)
    }

    pub fn not_changed(&mut self, func: &Ident, span: Span, defined: Option<Span>) {
        let mut diag = Diagnostic::new(
            "E0319",
            span,
            format!("`{}` does not change this argument", func.name),
            "marked with `mut`",
        )
        .help("remove `mut`");
        if let Some(defined) = defined {
            diag = diag.note(defined, "function defined here");
        }
        self.diags.push(diag);
    }

    /// While a function may change a place, it must not reach the same place
    /// through another argument. Plain values are copied, so they are fine.
    pub fn check_overlap(&mut self, args: &[Arg]) {
        // Two elements of a collection may be the same one, so only what they
        // are elements of is compared. Reading an element copies it.
        let places: Vec<(&Place, &Expr, bool)> = args
            .iter()
            .filter_map(|arg| match arg {
                Arg::Mut(target) => Some((target.root()?, target, true)),
                Arg::Value(value) => match &value.kind {
                    ExprKind::Place(place) if self.types.moves(value.ty) => {
                        Some((place, value, false))
                    }
                    _ => None,
                },
            })
            .collect();
        for (i, &(place, value, mutable)) in places.iter().enumerate() {
            let clash = places[..i].iter().find(|(other, _, other_mutable)| {
                (mutable || *other_mutable) && place.overlaps(other)
            });
            if let Some(&(_, other, other_mutable)) = clash {
                let text = self.text(value);
                let other_text = self.text(other);
                let (message, help) = if mutable && other_mutable && text != other_text {
                    (
                        format!("`{text}` and `{other_text}` may be the same"),
                        "both may change, so pass them to two separate calls".to_string(),
                    )
                } else {
                    (
                        format!("`{text}` is passed twice while it may change"),
                        format!("pass `copy({text})` as the one that is only read"),
                    )
                };
                self.diags.push(
                    Diagnostic::new("E0321", value.span, message, "passed again here")
                        .note(other.span, "first passed here")
                        .help(help),
                );
            }
        }
    }

    pub fn check_arg_count(
        &mut self,
        name: &Ident,
        got: usize,
        want: usize,
        defined: Option<Span>,
    ) -> bool {
        if got != want {
            let plural = if want == 1 { "" } else { "s" };
            let mut diag = Diagnostic::new(
                "E0315",
                name.span,
                format!("`{}` takes {want} argument{plural}, not {got}", name.name),
                "wrong number of arguments",
            );
            if let Some(span) = defined {
                diag = diag.note(span, "function defined here");
            }
            self.diags.push(diag);
        }
        got == want
    }
}

pub fn error(span: Span) -> Expr {
    Expr {
        kind: ExprKind::Bool(false),
        ty: Type::Error,
        span,
    }
}

/// What to do if a value has another type than the one that is needed.
pub fn conversion_help(expr: &Expr, want: Type) -> Option<String> {
    if let Some(help) = number_help(expr, want) {
        return Some(help);
    }
    Some(match (expr.ty, want) {
        (
            Type::Int
            | Type::Small(_)
            | Type::Float
            | Type::Float32
            | Type::Decimal
            | Type::Bool
            | Type::Date
            | Type::Time
            | Type::Duration,
            Type::String,
        ) => "convert it with `to_string(...)`".to_string(),
        (Type::String, Type::Float) => {
            "`.parse_float()` reads a number, and gives an Option".to_string()
        }
        (Type::String, Type::Decimal) => {
            "`.parse_decimal()` reads a number, and gives an Option".to_string()
        }
        (Type::String, Type::Date) => {
            "`.parse_date()` reads a date, and gives an Option".to_string()
        }
        (Type::String, Type::Time) => {
            "`.parse_time()` reads a time, and gives an Option".to_string()
        }
        (Type::String, Type::Bytes) => "`.to_bytes()` gives the bytes of a text".to_string(),
        (Type::Bytes, Type::String) => {
            "`.to_text()` gives an Option, as not all bytes are a text".to_string()
        }
        (Type::Bytes, Type::List(_)) => "`.to_list()` gives a List<UInt8>".to_string(),
        (Type::Array(_), Type::List(_)) => "`.to_list()` gives a List".to_string(),
        (Type::List(_), Type::Array(_)) => {
            "an Array has a fixed number of elements; start with `Array.filled(...)`, and set them in a loop"
                .to_string()
        }
        (Type::List(_), Type::Bytes) => "`.to_bytes()` makes them of a List<UInt8>".to_string(),
        (Type::Time, Type::Date) => "`.date()` gives its date, in UTC".to_string(),
        (Type::Date, Type::Time) => {
            "`.start()` gives the time at which it starts, in UTC".to_string()
        }
        (Type::Int, Type::Duration) => {
            "say what the number counts, as in `Duration.seconds(5)`".to_string()
        }
        _ => return None,
    })
}
