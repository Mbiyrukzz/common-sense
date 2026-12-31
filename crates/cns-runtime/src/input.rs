//! What a program gets from whoever runs it: environment variables, arguments, and what somebody types. As in `http.rs`, the
//! function for that says whether the current task has to wait.

use cns_vm::text::{MakeList, MakeText};

use crate::clock::is_simulated;
use crate::objects::{List, ListKind, New, NewList, Str, Text, for_c};
use crate::tasks::or_wait;
use crate::{or_stop, system};

/// Lets the program read its input. If it also uses the network, it needs that first.
#[cfg(not(target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_use_input() {
    let input = system::RealInput::new(crate::threads::events());
    crate::tasks::with(|tasks| tasks.input = Box::new(input));
}

/// Nobody types into a page.
#[cfg(target_arch = "wasm32")]
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_use_input() {}

/// The same in a program that watches itself, unless this run is simulated. Then nobody types
/// anything.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate_input() {
    if !is_simulated() {
        cns_use_input();
    }
}

for_c! {
    fn cns_get_variable(name: Str, is_none: &mut i64, value: &mut *mut Text) {
        let found = system::variable(name.str());
        *is_none = found.is_none().into();
        *value = or_stop(New.copy(&found.unwrap_or_default()));
    }

    fn cns_arguments(lists: *const ListKind,) -> *mut List {
        or_stop(NewList(lists).list(system::arguments().iter()))
    }

    fn cns_read_line(is_none: &mut i64, line: &mut *mut Text) -> bool {
        let found = or_wait(|tasks| tasks.requests.line(&New, &mut tasks.schedule, &*tasks.input));
        let Some(found) = found else { return true };
        let found = or_stop(found);
        *is_none = found.is_none().into();
        *line = or_stop(New.copy(&found.unwrap_or_default()));
        false
    }
}
