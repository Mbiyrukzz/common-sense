//! What only a program without a system needs, and `print_with`. `cns_bare.c` has the rest of that.

use std::ffi::c_char;
use std::sync::{Mutex, PoisonError};

use cns_vm::devices::Lines;
use cns_vm::text::MakeText;
use cns_vm::{Clock, TrapKind};

use crate::objects::{New, Text, for_c};
use crate::tasks::with;
use crate::{_exit, here, leave, or_stop, report, trace};

/// Shows an error that the processor or a browser has found, and where. The program was in the middle of something, so
/// nothing that it uses can be used here.
pub fn found(kind: &TrapKind) -> ! {
    // SAFETY: as in `stop`. This is no other thread, although it has a stack of its own.
    report(kind, unsafe { trace(here().top, true) });
    // SAFETY: this can be called at any time.
    unsafe { _exit(3) }
}

/// `error` is the number that the processor has for it.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_found_error(error: u64, address: u64) -> ! {
    found(&TrapKind::Processor { error, address })
}

/// The stack needs more memory, and there is none.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_found_no_memory() -> ! {
    found(&TrapKind::OutOfMemory)
}

/// The lines from which interrupts come, as `cns_bare.c` knows them.
pub struct RealLines {
    open: extern "C" fn(u32),
    take: extern "C" fn(u32) -> bool,
    has: extern "C" fn(u32) -> bool,
    rest_for: extern "C" fn(i64),
}

impl Lines for RealLines {
    fn open(&self, line: u32) {
        (self.open)(line);
    }

    fn take(&self, line: u32) -> bool {
        (self.take)(line)
    }

    fn has(&self, line: u32) -> bool {
        (self.has)(line)
    }
}

impl RealLines {
    /// Rests until then, or until there is an interrupt.
    pub fn wait(&self, until: Option<i64>, clock: &dyn Clock) {
        let left = until.map_or(i64::MAX, |until| until - clock.elapsed());
        (self.rest_for)(left.max(0));
    }
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_know_lines(
    open: extern "C" fn(u32),
    take: extern "C" fn(u32) -> bool,
    has: extern "C" fn(u32) -> bool,
    rest_for: extern "C" fn(i64),
) {
    let lines = RealLines {
        open,
        take,
        has,
        rest_for,
    };
    with(|tasks| tasks.lines = Some(lines));
}

for_c! {
    fn cns_wait_for_line(line: i64) -> bool {
        let found = with(|tasks| {
            // Only programs that have them call this.
            let lines = tasks.lines.as_ref()?;
            let found = tasks.requests.wait_for_line(line, &mut tasks.schedule, lines);
            Some(found.map_err(|waits| tasks.schedule.wait(waits)))
        });
        let Some(Ok(found)) = found else { return true };
        or_stop(found);
        false
    }

    fn cns_halt() {
        leave(0)
    }
}

/// `show` in `std/bare`. It gets the text, and frees it.
pub type Show = extern "C-unwind" fn(*mut Text);

/// What `print` uses, and the number of the function that the program has given for that.
static SHOWN_BY: Mutex<Option<(i64, Show)>> = Mutex::new(None);

fn shown_by() -> Option<(i64, Show)> {
    *SHOWN_BY.lock().unwrap_or_else(PoisonError::into_inner)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_set_printer(number: i64, show: Show) {
    *SHOWN_BY.lock().unwrap_or_else(PoisonError::into_inner) = Some((number, show));
}

for_c! {
    fn cns_get_printer(is_none: &mut i64, number: &mut i64) {
        let found = shown_by();
        *is_none = found.is_none().into();
        *number = found.map_or(0, |(number, _)| number);
    }
}

unsafe extern "C-unwind" {
    /// How many bytes this thread can still use without asking.
    safe fn cns_purse() -> *mut usize;
    static mut cns_is_showing: bool;
}

/// How much a function of the program can use to show an error, as this may be the end of its stack or its memory.
const STACK: usize = 48 << 10;
const MEMORY: usize = 64 << 10;

/// If the program shows its texts itself, it gets this one too. That can be in the middle of anything that it did.
pub fn show(text: &str) {
    let Some((_, show)) = shown_by() else {
        return;
    };
    // SAFETY: only one thread runs the program, and it is here.
    if unsafe { cns_is_showing } {
        // This is an error in what shows the first one.
        return;
    }
    let last = 0u8;
    let end = (&raw const last).cast_mut().cast::<c_char>();
    // SAFETY: as before. As with a function that C calls, no other task gets a
    // turn before this is over.
    let left = unsafe {
        let left = *cns_purse();
        *cns_purse() = left.max(MEMORY);
        cns_is_showing = true;
        left
    };
    let limit = std::mem::replace(&mut here().limit, end.wrapping_sub(STACK));
    here().in_c += 1;
    for line in text.lines() {
        show(or_stop(New.copy(line)));
    }
    // SAFETY: as before. A server goes on after an error in a request.
    unsafe {
        if left < MEMORY {
            *cns_purse() = left;
        }
        cns_is_showing = false;
    }
    here().limit = limit;
    here().in_c -= 1;
}
