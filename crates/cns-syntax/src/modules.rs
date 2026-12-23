//! Finds and parses every file that a program consists of.

use std::collections::HashMap;

use crate::ast::{File, Import};
use crate::source::{MAX_SOURCE, Sources};
use crate::{Diagnostic, Span, lexer, parser};

/// A whole program as written.
#[derive(Debug, Default)]
pub struct Program {
    /// The first one is where the program starts.
    pub modules: Vec<Module>,
    pub sources: Sources,
}

/// One file.
#[derive(Debug)]
pub struct Module {
    /// Where it is, such as `shop/orders`.
    pub path: String,
    pub file: File,
    /// For each import in the file, which module that is.
    pub imports: Vec<usize>,
}

/// The name to show for a file, and its text.
pub type Text = (String, String);

/// Why there is no file for an import.
pub struct Missing {
    pub label: String,
    pub help: Option<String>,
}

/// Parses a file and everything it imports, directly or not. `path` is where
/// that file is itself, and `find` gets the text of another one. The `others`
/// are included even if nothing imports them.
///
/// The program is only meaningful if no diagnostics are returned with it.
pub fn load(
    path: &str,
    (name, text): Text,
    others: Vec<(String, Text)>,
    find: &mut dyn FnMut(&str) -> Result<Text, Missing>,
) -> (Program, Vec<Diagnostic>) {
    let mut loader = Loader {
        program: Program::default(),
        known: HashMap::new(),
        diags: Vec::new(),
    };
    if loader.add(path, name, text).is_none() {
        let diag = too_large(Span::default());
        return (loader.program, vec![diag]);
    }
    // Adding modules makes this list longer.
    let mut next = 0;
    let mut others = others.into_iter();
    loop {
        if next == loader.program.modules.len() {
            let Some((path, (name, text))) = others.next() else {
                break;
            };
            if !loader.known.contains_key(&path) && loader.add(&path, name, text).is_none() {
                loader.diags.push(too_large(Span::default()));
                break;
            }
            continue;
        }
        let imports = std::mem::take(&mut loader.program.modules[next].file.imports);
        let found = imports.iter().filter_map(|i| loader.import(i, find));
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

struct Loader {
    program: Program,
    /// The modules found so far. The index is missing if there was a problem.
    known: HashMap<String, Option<usize>>,
    diags: Vec<Diagnostic>,
}

impl Loader {
    fn add(&mut self, path: &str, name: String, text: String) -> Option<usize> {
        let start = self.program.sources.add(name, text)?;
        let source = self.program.sources.files().last()?;
        let tokens = lexer::lex(&source.text, start, &mut self.diags);
        let file = parser::parse(&tokens, &mut self.diags);
        let index = self.program.modules.len();
        self.program.modules.push(Module {
            path: path.to_string(),
            file,
            imports: Vec::new(),
        });
        self.known.insert(path.to_string(), Some(index));
        Some(index)
    }

    fn import(
        &mut self,
        import: &Import,
        find: &mut dyn FnMut(&str) -> Result<Text, Missing>,
    ) -> Option<usize> {
        let path = import.path.as_str();
        if let Some(&known) = self.known.get(path) {
            return known;
        }
        self.known.insert(path.to_string(), None);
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
        if path == "std" || path.starts_with("std/") {
            let diag = problem("`std` is set aside for the standard library".to_string())
                .help("there is no standard library yet");
            self.diags.push(diag);
            return None;
        }
        match find(path) {
            Ok((name, text)) => {
                let index = self.add(path, name, text);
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

fn too_large(span: Span) -> Diagnostic {
    let limit = format!("a program can have {} MiB of source", MAX_SOURCE >> 20);
    Diagnostic::new("E0209", span, "the program is too large", limit)
}
