//! What somebody types. As in `http.rs`, the function for this says whether the current task has to wait.

use cns_system::RealInput;
use cns_vm::text::MakeText;

use crate::clock::is_simulated;
use crate::objects::{New, Text, for_c};
use crate::or_stop;
use crate::tasks::{events, with};

/// Lets the program read its input. If it also uses the network, it needs that first.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_use_input() {
    let input = RealInput::new(events());
    with(|tasks| tasks.input = Box::new(input));
}

/// The same in a program that watches itself, unless this run is simulated. Then nobody types
/// anything.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate_input() {
    if !is_simulated() {
        cns_use_input();
    }
}

for_c! {
    fn cns_read_line(is_none: &mut i64, line: &mut *mut Text) -> bool {
        let found = with(|tasks| {
            let found = tasks.requests.line(&New, &mut tasks.schedule, &*tasks.input);
            found.map_err(|waits| tasks.schedule.wait(waits))
        });
        let Ok(found) = found else { return true };
        let found = or_stop(found);
        *is_none = found.is_none().into();
        *line = or_stop(New.copy(&found.unwrap_or_default()));
        false
    }
}
