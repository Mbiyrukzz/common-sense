//! What to say about a program that was stopped. Native programs use parts of this too.

use std::collections::VecDeque;

use cns_bytecode::Pos;

use crate::{Location, Trap, TrapKind};

/// How many calls to show at each end of a long trace.
pub const TRACE_ENDS: usize = 5;

impl Trap {
    /// Several lines, without a break at the end. `goes_on` is true if only a request
    /// was stopped. Calls in files that are `hidden` are left out, and those of functions that only the
    /// compiler can name.
    pub fn report(&self, goes_on: bool, hidden: impl Fn(&str) -> bool) -> String {
        let mut lines = vec![self.kind.headline()];
        lines.extend(trace_lines(&self.trace, &hidden));
        for trace in &self.waiting {
            lines.push("Also waiting:".to_string());
            lines.extend(trace_lines(trace, &hidden));
        }
        if let Some(request) = &self.request {
            lines.push(answering(request, goes_on));
        }
        if self.listening {
            lines.push(LISTENING.to_string());
        }
        lines.join("\n")
    }
}

/// The line for an error in the answer to a request. `goes_on` is true if only that was stopped.
pub fn answering(request: &str, goes_on: bool) -> String {
    let goes_on = if goes_on { ". The server goes on" } else { "" };
    format!("While answering {request}{goes_on}")
}

/// The line for a program that waits forever, although it has a server.
pub const LISTENING: &str = "In a simulated run, only the program itself can send it requests";

fn trace_lines(trace: &[Location], hidden: &impl Fn(&str) -> bool) -> Vec<String> {
    let mut started_task = false;
    let shown = trace.iter().filter_map(|at| {
        started_task |= at.started_task;
        let is_shown = !hidden(&at.source) && !at.func.starts_with('%');
        is_shown.then(|| (at, std::mem::take(&mut started_task)))
    });
    call_lines(shown, |(at, started_task)| {
        let from = if started_task { "a task from " } else { "" };
        format!("{from}{}{}", at.func, place(&at.source, at.pos))
    })
}

/// A line for each call, or only for those at both ends if there are many. So `show` is not
/// called for the others: there can be millions.
pub fn call_lines<T>(calls: impl Iterator<Item = T>, show: impl Fn(T) -> String) -> Vec<String> {
    let line = |call| format!("  in {}", show(call));
    let mut calls = calls.fuse();
    let mut lines: Vec<String> = calls.by_ref().take(TRACE_ENDS).map(&line).collect();
    let mut last = VecDeque::with_capacity(TRACE_ENDS);
    let mut left_out = 0;
    for call in calls {
        if last.len() == TRACE_ENDS {
            last.pop_front();
            left_out += 1;
        }
        last.push_back(call);
    }
    if left_out > 0 {
        lines.push(format!("  ... {left_out} more calls ..."));
    }
    lines.extend(last.into_iter().map(&line));
    lines
}

/// Where a call is, to come after its name.
pub fn place(source: &str, pos: Option<Pos>) -> String {
    pos.map(|pos| format!(" ({source}:{}:{})", pos.line, pos.col))
        .unwrap_or_default()
}

impl TrapKind {
    /// The first line of a report.
    pub fn headline(&self) -> String {
        format!("[{}] Stopped: {self}", self.code())
    }
}
