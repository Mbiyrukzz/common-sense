//! What a program gets from whoever runs it: environment variables, arguments, and what somebody types. As in `http.rs`, the
//! function for that says whether the current task has to wait.

use std::ffi::{CStr, c_char, c_int};
use std::sync::OnceLock;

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

/// What comes after the name of the program, if `main` has said it.
static ARGUMENTS: OnceLock<Vec<String>> = OnceLock::new();

/// Takes what `main` was given. Rust finds that by itself on some systems, but not on Android. On Windows, it has to do that, as `main`
/// gets everything in an older form there, without most letters.
///
/// # Safety
/// There have to be this many texts, each with a zero at its end.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_know_arguments(count: c_int, args: *const *const c_char) {
    if cfg!(windows) {
        return;
    }
    let all = 1..usize::try_from(count).unwrap_or(0);
    // SAFETY: the caller promises this.
    let all = all.map(|i| unsafe { CStr::from_ptr(args.add(i).read()) });
    // As in `cns_system::arguments`, the others keep their places if one is no valid text.
    let all = all.map(|arg| arg.to_string_lossy().into_owned()).collect();
    let _ = ARGUMENTS.set(all);
}

for_c! {
    fn cns_get_variable(name: Str, is_none: &mut i64, value: &mut *mut Text) {
        let found = system::variable(name.str());
        *is_none = found.is_none().into();
        *value = or_stop(New.copy(&found.unwrap_or_default()));
    }

    fn cns_arguments(lists: *const ListKind,) -> *mut List {
        let all = ARGUMENTS.get().cloned();
        let all = all.unwrap_or_else(system::arguments);
        or_stop(NewList(lists).list(all.iter()))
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
