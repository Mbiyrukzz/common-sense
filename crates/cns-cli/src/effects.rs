//! What packages do to the world outside of the program, and what they may.

use std::collections::HashSet;

use cns_bytecode::Effect;
use cns_sema::allow::Allowed;
use cns_sema::effects::Written;
use cns_sema::hir::{self, ExprKind, FuncId, Piece, StmtKind};
use cns_syntax::{Diagnostic, ENTRY, Program, Span, is_std};
use cns_vm::TRACE_ENDS;

use crate::Compiled;
use crate::paths::Shown;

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

/// Shows what the project allows its packages although it does not need that.
pub fn unused(compiled: &Compiled) -> String {
    let (root, effects) = (&compiled.root, &compiled.checked.effects);
    let unused = Allowed::new(&root.lines).unused(effects, &compiled.source);
    if unused.is_empty() {
        return String::new();
    }
    let lines = unused.iter().map(|&(line, effect)| {
        let (name, _) = &root.packages[0].dependencies[line];
        format!("    `{name}` may {}\n", what_it_is(effect))
    });
    let lines: String = lines.collect();
    let file = root.manifest_of(0);
    format!("\nAllowed in {}, but not needed:\n{lines}", file.shown())
}

/// An error for each package that has an effect without being allowed to.
pub fn not_allowed(compiled: &Compiled) -> Vec<Diagnostic> {
    let (root, program) = (&compiled.root, &compiled.source);
    let effects = &compiled.checked.effects;
    let missing = Allowed::new(&root.lines).missing(effects, program);
    let diags = missing.into_iter().map(|missing| {
        let (from, to, effect) = (missing.from, missing.to, missing.effect);
        let name = root.name_for(from, to);
        let target = &missing.way.target;
        let what = match target.starts_with("godot.") {
            true => "call Godot, which can do anything",
            false => what_it_is(effect),
        };
        let message = format!("`{name}` is not allowed to {what}");
        let mut label = format!("this leads to `{target}`");
        if !missing.call.is_direct {
            // The code here does not show that it is this function that matters.
            let method = func_name(from, &effects.funcs[missing.call.to], program);
            label += &format!(" by way of `{method}`");
        }
        let help = root.how_to_allow(from, to, effect);
        let mut diag = Diagnostic::new("E0602", missing.call.span, message, label);
        if let Some(&(_, span)) = missing.way.steps.last() {
            diag = diag.note(span, "here");
        }
        diag.help(format!("if it should be, {help}"))
    });
    diags.collect()
}

/// Why a program cannot do something.
struct Because<'a> {
    code: &'static str,
    who: &'static str,
    /// What follows the way there.
    help: &'a str,
}

/// If the program runs without a system: an error for each effect that needs one.
pub fn without_system(compiled: &Compiled) -> Vec<Diagnostic> {
    let needing = [
        Effect::Files,
        Effect::Network,
        Effect::Databases,
        Effect::Environment,
        Effect::Input,
    ];
    if compiled.root.area.is_none() {
        return Vec::new();
    }
    let file = compiled.root.manifest_of(0);
    let because = Because {
        code: "E0603",
        who: "a program without a system",
        help: &format!(", and {} says `system = \"none\"`", file.shown()),
    };
    missing(&needing, because, compiled)
}

/// If the program is for a browser: an error for each effect that needs what no page has.
pub fn not_in_browser(compiled: &Compiled) -> Vec<Diagnostic> {
    let needing = [Effect::Files, Effect::Network, Effect::Databases];
    let because = Because {
        code: "E0603",
        who: "a program in a browser",
        help: "; a program for a system can, which is one without `--for web`",
    };
    missing(&needing, because, compiled)
}

/// An error for each thing of `std/bare` that this program does not have if it is a native one.
pub fn not_native(compiled: &Compiled) -> Vec<Diagnostic> {
    let device = Because {
        code: "E0604",
        who: "a native program",
        help: "; only `cns run` and `cns test` can",
    };
    let mut diags = missing(&[Effect::Device], device, compiled);
    if compiled.root.area.is_none() {
        let processor = Because {
            code: "E0604",
            who: "a program for a system",
            help: "; `cns run` and `cns test` can, with a simulated device; for a real one, write \
                   `system = \"none\"` under `[package]` in `common.toml`",
        };
        diags.extend(missing(&[Effect::Processor], processor, compiled));
        diags.sort_by_key(|diag| diag.span.start);
    }
    diags
}

/// If Godot runs the program: an error for each thing that a script cannot do. It always runs from the beginning to the end, as
/// the game stands still until then.
pub fn not_in_godot(compiled: &Compiled) -> Vec<Diagnostic> {
    if !compiled.root.is_for_godot {
        return Vec::new();
    }
    let needing = [Effect::Network, Effect::Databases, Effect::Input];
    let because = Because {
        code: "E0603",
        who: "a script for Godot",
        help: "; the game would stand still until an answer is there",
    };
    let mut diags = missing(&needing, because, compiled);

    let (checked, sources) = (&compiled.checked, &compiled.source.sources);
    let first = checked.scripts.iter().flat_map(|script| {
        let calls = script.calls.iter().map(|&(_, func)| func);
        let shared = script.shared.iter().map(|shared| shared.func);
        calls.chain(shared).chain([script.new])
    });
    // Each with the place where the program calls the standard library, if this is a part of it.
    let mut left: Vec<(FuncId, Option<Span>)> = first.map(|func| (func, None)).collect();
    let mut seen: HashSet<FuncId> = left.iter().map(|&(func, _)| func).collect();
    let mut found: Vec<(Waits, Span)> = Vec::new();
    while let Some((func, called)) = left.pop() {
        hir::walk(&checked.funcs[func].body, &mut |piece| {
            let span = match piece {
                Piece::Stmt(stmt) => stmt.span,
                Piece::Expr(expr) => expr.span,
            };
            let in_std = is_std(&sources.files()[sources.index(span)].name);
            let own = if in_std { called } else { None };
            if let Some(waits) = Waits::of(piece)
                && !found.iter().any(|(known, _)| *known == waits)
            {
                found.push((waits, own.unwrap_or(span)));
            }
            if let Some(func) = hir::called(piece)
                && seen.insert(func)
            {
                left.push((func, own.or(Some(span))));
            }
        });
    }
    diags.extend(found.into_iter().map(|(waits, span)| {
        let (what, label, help) = waits.says();
        let message = format!("a script for Godot cannot {what}");
        Diagnostic::new("E0603", span, message, label).help(help)
    }));
    diags.sort_by_key(|diag| diag.span.start);
    diags
}

/// What no script can do, and is no effect.
#[derive(Clone, Copy, PartialEq)]
enum Waits {
    Tasks,
    Sleep,
}

impl Waits {
    fn of(piece: Piece) -> Option<Waits> {
        match piece {
            Piece::Stmt(stmt) => {
                matches!(stmt.kind, StmtKind::Scope { .. }).then_some(Waits::Tasks)
            }
            Piece::Expr(expr) => match expr.kind {
                ExprKind::Spawn(..) | ExprKind::Channel(_) => Some(Waits::Tasks),
                ExprKind::Sleep(_) => Some(Waits::Sleep),
                _ => None,
            },
        }
    }

    /// What it cannot do, a label and some help.
    fn says(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Waits::Tasks => (
                "use tasks yet",
                "this has to do with tasks",
                "Godot calls it for each picture, so what takes long can be done in several parts",
            ),
            Waits::Sleep => (
                "`sleep`",
                "the game would stand still until then",
                "add up the seconds that `process` gets, and do it when enough of them are over",
            ),
        }
    }
}

/// An error for each of these effects that the program has.
fn missing(needing: &[Effect], because: Because, compiled: &Compiled) -> Vec<Diagnostic> {
    let effects = &compiled.checked.effects;
    // Tests do not run in such a program, so they can do all of this.
    let is_main = |func: &Written| func.module == 0 && func.name == "main";
    let main = effects.funcs.iter().position(is_main);
    let scripts = compiled.checked.scripts.iter();
    let scripts = scripts.flat_map(|script| {
        let shared = script.shared.iter().map(|shared| shared.written);
        script.written.iter().copied().chain(shared)
    });
    let first: Vec<usize> = main.into_iter().chain(scripts).collect();
    let ways = needing.iter().filter_map(|&effect| {
        let ways = first.iter().filter_map(|&func| effects.way(func, effect));
        let way = ways.min_by_key(|way| way.steps.len())?;
        Some((effect, way))
    });
    let mut diags: Vec<Diagnostic> = ways
        .map(|(effect, way)| {
            let names = way.steps.iter().map(|&(func, _)| {
                let func = &effects.funcs[func];
                func_name(0, func, &compiled.source)
            });
            let names: Vec<String> = names.chain([way.target.clone()]).collect();
            let message = format!("{} cannot {}", because.who, what_it_is(effect));
            let label = format!("this leads to `{}`", way.target);
            let first = way.steps.first().map_or(Span::new(0, 0), |&(_, span)| span);
            let diag = Diagnostic::new(because.code, first, message, label);
            let diag = match &way.steps[..] {
                [_, .., (_, last)] => diag.note(*last, "here"),
                _ => diag,
            };
            diag.help(format!(
                "the way there is `{}`{}",
                names.join(" > "),
                because.help
            ))
        })
        .collect();
    diags.sort_by_key(|diag| diag.span.start);
    diags
}

fn what_it_is(effect: Effect) -> &'static str {
    match effect {
        Effect::Files => "use files",
        Effect::Network => "use the network",
        Effect::Databases => "use databases",
        Effect::Environment => "read environment variables or arguments",
        Effect::Raw => "use C or raw memory, which can do anything",
        Effect::Input => "read what somebody types",
        Effect::Processor => "use ports, interrupts or `halt`",
        Effect::Device => "simulate a device",
    }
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
        if effects.funcs[func].in_std.is_some() {
            text += &format!("{name} > ");
            continue;
        }
        let source = &program.sources.files()[program.sources.index(span)];
        let (line, column) = source.position(span);
        text += &format!("{name} ({}:{line}:{column}) > ", source.name);
    }
    text + &way.target
}

/// A function as the main file of `package` would call it.
fn func_name(package: usize, func: &Written, program: &Program) -> String {
    if let Some(name) = &func.in_std {
        return name.clone();
    }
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
