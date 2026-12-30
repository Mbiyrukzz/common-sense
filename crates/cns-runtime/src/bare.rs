//! What only a program without a system needs. `cns_bare.c` has the rest of that.

use cns_vm::TrapKind;

use crate::{_exit, cns_top, report, trace};

/// Shows an error that the processor has found, and where. The program was in the middle of something, so nothing that
/// it uses can be used here.
fn found(kind: &TrapKind) -> ! {
    // SAFETY: as in `stop`. This is no other thread, although it has a stack of its own.
    report(kind, unsafe { trace(cns_top) });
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
