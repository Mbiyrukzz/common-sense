//! Finds and parses every file that a program consists of.

use std::collections::HashMap;

use crate::ast::{File, Import};
use crate::source::{MAX_SOURCE, Sources};
use crate::{Diagnostic, Span, derive, lexer, parser};

/// What `Module::package` is for the standard library.
pub const STD: usize = usize::MAX;

/// The modules of the standard library.
const STD_MODULES: &[(&str, &str)] = &[
    ("bare", include_str!("../std/bare.cns")),
    ("http", include_str!("../std/http.cns")),
    ("raw", include_str!("../std/raw.cns")),
    ("sql", include_str!("../std/sql.cns")),
];

/// The path of the module with the type `Sql`. It is there if something needs that, even without
/// an import.
pub const STD_SQL: &str = "std/sql";

/// The path of the module for programs without a system.
pub const STD_BARE: &str = "std/bare";

/// The path of the module for raw memory.
pub const STD_RAW: &str = "std/raw";

/// The paths of modules that no program can import. They are there if something needs them.
pub const STD_JSON: &str = "std/json";
pub const STD_LISTS: &str = "std/lists";
pub const STD_VECTORS: &str = "std/vectors";
const HIDDEN_MODULES: &[(&str, &str)] = &[
    ("json", include_str!("../std/json.cns")),
    ("lists", include_str!("../std/lists.cns")),
    ("vectors", include_str!("../std/vectors.cns")),
];

/// The path of the module for Godot. Only programs for that have it, and so do the packages that they use.
pub const GODOT: &str = "godot";

/// Whether a source with this name is a part of the standard library, or the module for Godot.
pub fn is_std(source: &str) -> bool {
    source.starts_with("<std/") || source == "<godot>"
}

/// The same for the path of a module.
pub fn is_std_path(path: &str) -> bool {
    path.starts_with("std/") || path == GODOT
}

/// What to do with the tests of a program. Those of other packages are always left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tests {
    /// It is as if they were not there. Only their grammar has to be right.
    #[default]
    LeftOut,
    /// They are a part of the program, which still starts at `main`.
    Included,
    /// The program is there for its tests, so it needs no `main`.
    Wanted,
}

/// What a program is made for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Purpose {
    pub tests: Tests,
    /// Whether Godot starts it, and not its `main`.
    pub is_for_godot: bool,
}

impl From<Tests> for Purpose {
    fn from(tests: Tests) -> Self {
        Purpose {
            tests,
            is_for_godot: false,
        }
    }
}

/// A whole program as written.
#[derive(Debug, Default)]
pub struct Program {
    pub purpose: Purpose,
    /// The first one is where the program starts.
    pub modules: Vec<Module>,
    pub sources: Sources,
}

impl Program {
    /// The module of the standard library with this path, if the program needs it.
    pub fn std_module(&self, path: &str) -> Option<usize> {
        let mut modules = self.modules.iter();
        modules.position(|module| module.package == STD && module.path == path)
    }
}

/// One file.
#[derive(Debug)]
pub struct Module {
    /// Where it is, such as `shop/orders`.
    pub path: String,
    /// The package that it is in, by its position among those of the program, or
    /// `STD`.
    pub package: usize,
    pub file: File,
    /// For each import in the file, which module that is.
    pub imports: Vec<usize>,
}

/// The name to show for a file, and its text.
pub type Text = (String, String);

/// Files with a `common.toml` of their own.
#[derive(Debug, Default)]
pub struct Package {
    /// How to refer to it in messages. That of the program itself is not in the
    /// paths of its modules.
    pub name: String,
    /// What its files call other packages, and which ones these are.
    pub dependencies: Vec<(String, usize)>,
}

/// The module of a package that is imported by the name of the package alone.
pub const ENTRY: &str = "lib";

/// A file to look for.
pub struct Wanted<'a> {
    pub package: usize,
    /// Where it is in that package, such as `shop/orders`.
    pub path: &'a str,
    /// What the import calls that package, unless it is the file's own.
    pub name: Option<&'a str>,
}

/// Why there is no file for an import.
pub struct Missing {
    pub label: String,
    pub help: Option<String>,
}

/// Parses a file and everything it imports, directly or not. `path` is where
/// that file is itself, and `find` gets the text of another one. The `others`
/// are included even if nothing imports them. The first of the `packages` is
/// the one that all of these are in; without packages there is only that one.
///
/// The program is only meaningful if no diagnostics are returned with it.
pub fn load(
    path: &str,
    text: Text,
    others: Vec<(String, Text)>,
    packages: &[Package],
    find: &mut Find,
) -> (Program, Vec<Diagnostic>) {
    load_with(Purpose::default(), path, text, others, packages, find)
}

/// The same for a certain purpose. Tests are those of the first package.
pub fn load_with(
    purpose: Purpose,
    path: &str,
    (name, text): Text,
    others: Vec<(String, Text)>,
    packages: &[Package],
    find: &mut Find,
) -> (Program, Vec<Diagnostic>) {
    let program = Program {
        purpose,
        ..Program::default()
    };
    let mut loader = Loader {
        packages,
        program,
        known: HashMap::new(),
        needs_sql: false,
        needs_json: false,
        needs_lists: false,
        needs_vectors: false,
        diags: Vec::new(),
    };
    if loader.add((0, path), name, text).is_none() {
        let diag = too_large(Span::default());
        return (loader.program, vec![diag]);
    }
    // Adding modules makes this list longer.
    let mut next = 0;
    let mut others = others.into_iter();
    loop {
        if next == loader.program.modules.len() {
            let Some((path, (name, text))) = others.next() else {
                // Each one can be for those before it.
                let has_all = (!loader.needs_vectors || loader.add_std(STD_VECTORS))
                    && (!loader.needs_sql || loader.add_std(STD_SQL))
                    && (!loader.needs_json || loader.add_std(STD_JSON))
                    && (!loader.needs_lists || loader.add_std(STD_LISTS));
                if !has_all {
                    loader.diags.push(too_large(Span::default()));
                }
                break;
            };
            let known = loader.known.contains_key(&(0, path.clone()));
            if !known && loader.add((0, &path), name, text).is_none() {
                loader.diags.push(too_large(Span::default()));
                break;
            }
            continue;
        }
        let imports = std::mem::take(&mut loader.program.modules[next].file.imports);
        let found = imports.iter().filter_map(|i| loader.import(next, i, find));
        let found: Vec<usize> = found.collect();
        let module = &mut loader.program.modules[next];
        module.imports = found;
        module.file.imports = imports;
        next += 1;
    }
    let mut diags = loader.diags;
    diags.sort_by_key(|d| d.span.start);
    (loader.program, diags)
}

type Find<'a> = dyn FnMut(Wanted) -> Result<Text, Missing> + 'a;

struct Loader<'a> {
    packages: &'a [Package],
    program: Program,
    /// The modules found so far, by package and path. The index is missing if
    /// there was a problem.
    known: HashMap<(usize, String), Option<usize>>,
    /// Whether a module so far has an `sql"..."`, or names its type.
    needs_sql: bool,
    /// Whether one has something to do with `ToJson` or `FromJson`.
    needs_json: bool,
    /// Whether one may use a method of Lists that is written in cns-lang.
    needs_lists: bool,
    /// The same for `std/vectors`.
    needs_vectors: bool,
    diags: Vec<Diagnostic>,
}

impl Loader<'_> {
    fn add(&mut self, (package, path): (usize, &str), name: String, text: String) -> Option<usize> {
        let start = self.program.sources.add(name, text)?;
        let source = self.program.sources.files().last()?;
        let before = self.diags.len();
        let mut tokens = lexer::lex(&source.text, start, &mut self.diags);
        let mut file = parser::parse(&tokens, package == STD, &mut self.diags);
        if package != 0 || self.program.purpose.tests == Tests::LeftOut {
            // Whatever only they need is not a part of the program either.
            for test in file.tests.drain(..).rev() {
                tokens.drain(test.tokens);
            }
        }
        self.needs_sql |= derive::needs_sql(&tokens);
        self.needs_json |= derive::needs_json(&tokens);
        self.needs_lists |= derive::needs_lists(&tokens);
        self.needs_vectors |= derive::needs_vectors(&tokens);
        // After other mistakes, a part of the file can be missing.
        if self.diags.len() == before {
            derive::derive(&mut file, &mut self.diags);
        }
        let index = self.program.modules.len();
        if index == 0 {
            derive::start(&mut file);
        }
        self.program.modules.push(Module {
            path: match package {
                0 => path.to_string(),
                STD if path == GODOT => path.to_string(),
                STD => format!("std/{path}"),
                _ if path == ENTRY => self.packages[package].name.clone(),
                _ => format!("{}/{path}", self.packages[package].name),
            },
            package,
            file,
            imports: Vec::new(),
        });
        let key = (package, path.to_string());
        self.known.insert(key, Some(index));
        Some(index)
    }

    /// Adds a module of the standard library that the program uses without an import, unless it
    /// is there. This gives false if there is no more room for it.
    fn add_std(&mut self, path: &str) -> bool {
        let name = path.trim_start_matches("std/");
        if self.known.contains_key(&(STD, name.to_string())) {
            return true;
        }
        let mut all = STD_MODULES.iter().chain(HIDDEN_MODULES);
        let known = all.find(|(known, _)| *known == name);
        let (_, text) = known.expect("a path of these");
        self.add((STD, name), format!("<{path}>"), text.to_string())
            .is_some()
    }

    /// What an import in a file of `package` leads to.
    fn wanted<'i>(&self, package: usize, path: &'i str) -> Wanted<'i> {
        let (first, rest) = path.split_once('/').unwrap_or((path, ENTRY));
        let named = self.packages.get(package).and_then(|package| {
            let mut all = package.dependencies.iter();
            all.find(|(name, _)| name == first)
        });
        match named {
            Some(&(_, package)) => Wanted {
                package,
                path: rest,
                name: Some(first),
            },
            None => Wanted {
                package,
                path,
                name: None,
            },
        }
    }

    /// `import std/http`
    fn import_std(&mut self, import: &Import) -> Option<usize> {
        let name = import.path.strip_prefix("std/").unwrap_or_default();
        if let Some(&known) = self.known.get(&(STD, name.to_string())) {
            return known;
        }
        let found = STD_MODULES.iter().find(|(known, _)| *known == name);
        let Some((_, text)) = found else {
            let message = format!("cannot import `{}`", import.path);
            let label = "there is no such module in the standard library";
            self.diags.push(
                Diagnostic::new("E0209", import.span, message, label)
                    .help(format!("it has {}", std_modules())),
            );
            return None;
        };
        let index = self.add((STD, name), format!("<std/{name}>"), text.to_string());
        if index.is_none() {
            self.diags.push(too_large(import.span));
        }
        index
    }

    fn import_godot(&mut self, import: &Import) -> Option<usize> {
        if let Some(&known) = self.known.get(&(STD, GODOT.to_string())) {
            return known;
        }
        // Many functions of Godot work with them.
        self.needs_vectors = true;
        let text = include_str!("../std/godot.cns");
        let index = self.add((STD, GODOT), format!("<{GODOT}>"), text.to_string());
        if index.is_none() {
            self.diags.push(too_large(import.span));
        }
        index
    }

    fn import(&mut self, from: usize, import: &Import, find: &mut Find) -> Option<usize> {
        let path = import.path.as_str();
        if path == "std" || path.starts_with("std/") {
            return self.import_std(import);
        }
        if path == GODOT && self.program.purpose.is_for_godot {
            return self.import_godot(import);
        }
        let wanted = self.wanted(self.program.modules[from].package, path);
        let key = (wanted.package, wanted.path.to_string());
        if let Some(&known) = self.known.get(&key) {
            return known;
        }
        self.known.insert(key, None);
        let problem = |label: String| {
            let message = format!("cannot import `{path}`");
            Diagnostic::new("E0209", import.span, message, label)
        };
        // Some systems do not tell `Orders.cns` from `orders.cns`, so that the
        // same file could be found under two names.
        let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_/".contains(c);
        if !path.chars().all(allowed) {
            let diag = problem("not a name for a module".to_string())
                .help("names of modules consist of lowercase letters a to z, digits and `_`");
            self.diags.push(diag);
            return None;
        }
        let place = (wanted.package, wanted.path);
        match find(wanted) {
            Ok((name, text)) => {
                let index = self.add(place, name, text);
                if index.is_none() {
                    self.diags.push(too_large(import.span));
                }
                index
            }
            Err(missing) => {
                let mut diag = problem(missing.label);
                diag.help = missing.help;
                self.diags.push(diag);
                None
            }
        }
    }
}

/// Names of modules that exist, for the help of an error.
fn std_modules() -> String {
    let names = STD_MODULES.iter().map(|(name, _)| format!("`std/{name}`"));
    names.collect::<Vec<_>>().join(", ")
}

fn too_large(span: Span) -> Diagnostic {
    let limit = format!("a program can have {} MiB of source", MAX_SOURCE >> 20);
    Diagnostic::new("E0209", span, "the program is too large", limit)
}
