//! Shows what each package does to the world outside of the program.

use cns_bytecode::Effect;
use cns_sema::effects::Written;
use cns_syntax::{ENTRY, Program};

use crate::{Compiled, TRACE_ENDS};

/// One line for each effect of a package, with the shortest way there, or one
/// that says that there is none.
pub fn table(compiled: &Compiled) -> String {
    let (root, program) = (&compiled.root, &compiled.source);
    let mut rows = Vec::new();
    for package in 0..root.packages.len() {
        let name = root.shown_name(package);
        let mut modules = program.modules.iter();
        if !modules.any(|module| module.package == package) {
            rows.push((name, "not imported".to_string(), String::new()));
            continue;
        }
        let before = rows.len();
        for effect in Effect::ALL {
            let is_own = |func: &Written| program.modules[func.module].package == package;
            let Some(func) = compiled.checked.effects.nearest(effect, is_own) else {
                continue;
            };
            let way = way(package, func, effect, compiled);
            rows.push((name.clone(), effect.to_string(), way));
        }
        if rows.len() == before {
            rows.push((name, "none".to_string(), String::new()));
        }
    }
    let width = |texts: &mut dyn Iterator<Item = &String>| {
        let lengths = texts.map(|text| text.chars().count());
        lengths.max().unwrap_or(0) + 4
    };
    let names = width(&mut rows.iter().map(|(name, ..)| name));
    let with_way = rows.iter().filter(|(.., way)| !way.is_empty());
    let kinds = width(&mut with_way.map(|(_, effect, _)| effect));
    let lines = rows.iter().map(|(name, effect, way)| {
        let line = format!("{name:names$}{effect:kinds$}{way}");
        format!("{}\n", line.trim_end())
    });
    lines.collect()
}

/// `main (src/main.cns:4:11) > report.save (../report/src/lib.cns:6:12) > File.write`
fn way(package: usize, func: usize, effect: Effect, compiled: &Compiled) -> String {
    let (program, effects) = (&compiled.source, &compiled.checked.effects);
    let Some(way) = effects.way(func, effect) else {
        return String::new();
    };
    let hidden = way.steps.len().saturating_sub(2 * TRACE_ENDS);
    let mut text = String::new();
    for (i, &(func, span)) in way.steps.iter().enumerate() {
        if hidden > 0 && i == TRACE_ENDS {
            text += &format!("... {hidden} more ... > ");
        }
        if hidden > 0 && (TRACE_ENDS..TRACE_ENDS + hidden).contains(&i) {
            continue;
        }
        let name = func_name(package, &effects.funcs[func], program);
        let source = &program.sources.files()[program.sources.index(span)];
        let (line, column) = source.position(span);
        text += &format!("{name} ({}:{line}:{column}) > ", source.name);
    }
    text + &way.target()
}

/// A function as the main file of `package` would call it.
fn func_name(package: usize, func: &Written, program: &Program) -> String {
    let module = &program.modules[func.module];
    let path = module.path.as_str();
    let is_main = match module.package {
        // A library starts with a module that has no name and is not a file.
        0 if program.modules[0].path.is_empty() => path == ENTRY,
        0 => func.module == 0,
        // These have the name of the package in front.
        _ => !path.contains('/'),
    };
    if is_main && module.package == package {
        return func.name.clone();
    }
    let module = path.rsplit('/').next().unwrap_or_default();
    format!("{module}.{}", func.name)
}
