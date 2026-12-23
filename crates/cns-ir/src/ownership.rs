//! Finds uses of structs that have been moved away.
//!
//! Each function is followed along every path, tracking which slots may have
//! been moved. Working on slots makes moving a single field come out right:
//! the rest of the struct stays usable, and assigning the field restores it.

use std::collections::{BTreeMap, HashSet};

use cns_sema::hir::LocalId;
use cns_syntax::Diagnostic;

use crate::mir::{Block, BlockId, Body, Event, EventKind};

/// The slots that may have been moved, and by what.
type Moved<'a> = BTreeMap<LocalId, &'a Event>;

pub fn check(body: &Body) -> Vec<Diagnostic> {
    let blocks = &body.blocks;
    let moves = |block: &Block| block.events.iter().any(|e| e.kind == EventKind::Move);
    if !blocks.iter().any(moves) {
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
            if event.kind != EventKind::Set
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
        EventKind::Move => moved.extend(event.slots().map(|slot| (slot, event))),
        EventKind::Set => event.slots().for_each(|slot| {
            moved.remove(&slot);
        }),
    }
}

fn report(used: &Event, by: &Event) -> Diagnostic {
    let (name, moved) = (&used.name, &by.name);
    let help = format!("to keep it, move a copy instead: `copy({moved})`");
    if used.span == by.span {
        return Diagnostic::new(
            "E0501",
            used.span,
            format!("`{name}` is moved again by the next turn of the loop"),
            "already gone the second time",
        )
        .help(help);
    }
    // `moved` may be a field of what is used, or the other way around.
    let message = if moved.len() > name.len() {
        format!("`{name}` is incomplete, because `{moved}` was moved")
    } else {
        format!("`{name}` was moved and can no longer be used")
    };
    Diagnostic::new("E0501", used.span, message, "used here")
        .note(by.span, "moved here")
        .help(help)
}
