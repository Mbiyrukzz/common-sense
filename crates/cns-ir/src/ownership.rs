//! Finds uses of values that have been moved away, and of names from a `match`
//! whose value has since changed.
//!
//! Each function is followed along every path, tracking which slots may have
//! been moved. Working on slots makes moving a single field come out right:
//! the rest of the struct stays usable, and assigning the field restores it.

use std::collections::{BTreeMap, HashSet};

use cns_sema::hir::{LocalId, OnlyOne};
use cns_syntax::Diagnostic;

use crate::mir::{BlockId, Body, Event, EventKind};

/// The slots that may no longer be used, and why.
type Moved<'a> = BTreeMap<LocalId, &'a Event>;

pub fn check(body: &Body) -> Vec<Diagnostic> {
    let blocks = &body.blocks;
    let ends = |e: &Event| matches!(e.kind, EventKind::Move | EventKind::Change);
    if !blocks.iter().any(|block| block.events.iter().any(ends)) {
        return Vec::new();
    }

    // What may have been moved when each block starts. Sets only ever grow, so
    // this reaches a fixed point.
    let mut starts: Vec<Option<Moved>> = vec![None; blocks.len()];
    starts[0] = Some(Moved::new());
    let mut work: Vec<BlockId> = vec![0];
    while let Some(id) = work.pop() {
        let mut moved = starts[id].clone().expect("set before being queued");
        for event in &blocks[id].events {
            apply(event, &mut moved);
        }
        for next in blocks[id].end.targets() {
            let changed = match &mut starts[next] {
                Some(known) => {
                    let before = known.len();
                    for (&slot, &event) in &moved {
                        known.entry(slot).or_insert(event);
                    }
                    known.len() > before
                }
                unknown => {
                    *unknown = Some(moved.clone());
                    true
                }
            };
            if changed {
                work.push(next);
            }
        }
    }

    // Every use that a move may have reached.
    let mut mistakes: Vec<(&Event, &Event)> = Vec::new();
    for (block, start) in blocks.iter().zip(starts) {
        // Blocks that cannot be reached have no start.
        let Some(mut moved) = start else { continue };
        for event in &block.events {
            if matches!(event.kind, EventKind::Use | EventKind::Move)
                && let Some((_, &by)) = moved.range(event.slots()).next()
            {
                mistakes.push((event, by));
            }
            apply(event, &mut moved);
        }
    }
    // One report per move: its first use says enough.
    mistakes.sort_by_key(|(used, _)| used.span.start);
    let mut reported = HashSet::new();
    mistakes
        .into_iter()
        .filter(|(_, by)| reported.insert((by.span.start, by.span.end)))
        .map(|(used, by)| report(used, by))
        .collect()
}

fn apply<'a>(event: &'a Event, moved: &mut Moved<'a>) {
    match event.kind {
        EventKind::Use => {}
        EventKind::Move | EventKind::Change => {
            moved.extend(event.slots().map(|slot| (slot, event)))
        }
        EventKind::Set => event.slots().for_each(|slot| {
            moved.remove(&slot);
        }),
    }
}

fn report(used: &Event, by: &Event) -> Diagnostic {
    let (name, moved) = (&used.name, &by.name);
    if by.kind == EventKind::Change {
        return Diagnostic::new(
            "E0502",
            used.span,
            format!("`{name}` is gone, because `{moved}` was changed"),
            "used here",
        )
        .note(by.span, "changed here")
        .help(format!("use `{name}` before the change"));
    }
    let help = match by.only_one {
        None => format!("to keep it, move a copy instead: `copy({moved})`"),
        Some(OnlyOne::Task) => "a Task has one owner, and gives its result once".to_string(),
        Some(OnlyOne::Transaction) => {
            "a Transaction has one owner, and is over after `commit`".to_string()
        }
    };
    if used.span == by.span {
        return Diagnostic::new(
            "E0501",
            used.span,
            format!("`{name}` is moved again by the next turn of the loop"),
            "already gone the second time",
        )
        .help(help);
    }
    let inside = |part: &str, whole: &str| {
        part.strip_prefix(whole)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    };
    let message = if inside(name, moved) {
        format!("`{name}` was moved and can no longer be used")
    } else if inside(moved, name) || by.count < used.count {
        format!("`{name}` is incomplete, because `{moved}` was moved")
    } else {
        // Different names for overlapping values, one of them from a `match`.
        format!("`{name}` can no longer be used, because `{moved}` was moved")
    };
    Diagnostic::new("E0501", used.span, message, "used here")
        .note(by.span, "moved here")
        .help(help)
}
