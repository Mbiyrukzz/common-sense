//! What native programs need if several threads run their tasks, and how the network and others tell them that something
//! has happened. `cns_tasks.c` has the rest. A program in a browser has nothing of this.

use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use cns_system::events::{Bell, ToProgram};
use cns_system::network::OnlyEvents;
use cns_system::on_time;
use cns_vm::schedule::{MAIN, NOBODY, TURN};

use crate::clock::{seed, threads, with_clock};
use crate::tasks::{CURRENT, IS_READY, NEXT_ALARM, Stopped, Task, Tasks, locked, with};

/// This rings when something has happened outside of the program.
static BELL: OnceLock<Arc<Bell>> = OnceLock::new();

thread_local! {
    /// How something else than the network can say that the program should go on.
    static EVENTS: RefCell<Option<ToProgram>> = const { RefCell::new(None) };
}

/// The network has a place for events.
pub fn use_events(events: ToProgram) {
    let _ = BELL.set(events.bell());
    EVENTS.set(Some(events));
}

/// Where to send them. If the program has no network, this makes that place.
pub fn events() -> ToProgram {
    if EVENTS.with_borrow(Option::is_none) {
        let network = OnlyEvents::new();
        use_events(network.events());
        with(|tasks| tasks.network = Box::new(network));
    }
    let events = EVENTS.with_borrow(Clone::clone);
    events.expect("there is a place for them now")
}

/// Whether something may have happened outside.
fn has_rung() -> bool {
    BELL.get().is_some_and(|bell| bell.has_rung())
}

impl Tasks {
    /// Lets those go on whose time has come, or for whom there is something from outside. If several threads run tasks, each
    /// does this before it takes one. Gives false if the time for a request is up, which has to be dealt with first.
    fn look(&mut self) -> bool {
        let has_rung = BELL.get().is_some_and(|bell| bell.hear());
        let is_idle = self.requests.is_idle();
        if self.schedule.next_alarm().is_none() && is_idle && !has_rung {
            return true;
        }
        let now = with_clock(|clock| clock.elapsed());
        self.schedule.wake(now);
        if !is_idle || has_rung {
            self.requests
                .call_next(&mut self.schedule, &*self.databases);
            self.take_events(now);
        }
        self.requests.deadline().is_none_or(|time| time > now)
    }
}

/// The task that has its turn now, for one of several threads. That one has the lock. Gives nothing if there is no task for
/// it now. It says how many are left, for any thread and only for the first one.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_take_task(
    turn: &mut i64,
    is_first: bool,
    ready: &mut usize,
    staying: &mut usize,
) -> *mut Task {
    locked(|tasks| {
        let found = match tasks.look() && tasks.schedule.pick_for(is_first) {
            true => {
                *turn = tasks.turn();
                *tasks.schedule.mine()
            }
            false => {
                tasks.schedule.go_on_as(NOBODY);
                std::ptr::null_mut()
            }
        };
        (*ready, *staying) = tasks.schedule.ready();
        found
    })
}

/// Answers the next request whose time is up. If a task still works for it, this stops that one, and gives true. Then it has
/// to be cleaned up before the next call.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_give_up_late(stopped: Stopped) -> bool {
    locked(|tasks| {
        let Some(time) = tasks.requests.deadline() else {
            return false;
        };
        let now = with_clock(|clock| clock.elapsed());
        if time > now {
            return false;
        }
        let late = tasks.requests.give_up_late(now, &*tasks.network);
        late.map(|task| tasks.stop(task, stopped)).is_some()
    })
}

/// Whether something can happen outside that a task waits for.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_is_expected() -> bool {
    locked(|tasks| tasks.requests.need_network())
}

/// How long the next turn of the current task is, or 0 if there is something else to do. This does not need the lock.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_next_turn(needs: i64) -> i64 {
    let is_time = || {
        let alarm = NEXT_ALARM.load(Ordering::Relaxed);
        alarm != i64::MAX && alarm <= with_clock(|clock| clock.elapsed())
    };
    match seed().is_some() || IS_READY.load(Ordering::Relaxed) || has_rung() || is_time() {
        true => 0,
        false => needs.max(TURN as i64),
    }
}

/// The current task goes on in another thread than the first one.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_leave_first() {
    locked(|tasks| tasks.schedule.leave_first());
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_count_ready() -> usize {
    locked(|tasks| tasks.schedule.ready().0)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_next_alarm() -> i64 {
    NEXT_ALARM.load(Ordering::Relaxed)
}

/// The threads that run tasks, by their numbers, for whoever wants to call them.
static THREADS: [OnceLock<Thread>; 64] = [const { OnceLock::new() }; 64];

/// How much memory a thread has for itself. Tasks have their own.
const STACK: usize = 256 << 10;

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_count_threads() -> i32 {
    threads().try_into().unwrap_or(i32::MAX)
}

/// From now on, several threads run tasks. This one has the current task.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_share_tasks() {
    CURRENT.set(MAIN);
    with(|tasks| tasks.schedule.share());
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_let_main_move(can: bool) {
    with(|tasks| tasks.schedule.stay(MAIN, !can));
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_start_thread(number: i32, run: extern "C-unwind" fn(i32)) -> bool {
    let thread = std::thread::Builder::new().stack_size(STACK);
    thread.spawn(move || run(number)).is_ok()
}

/// Says which number this thread has.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_know_thread(number: i32) {
    let _ = THREADS[number as usize].set(std::thread::current());
}

/// Lets a thread go on that rests, or will soon do so.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_call_thread(number: i32) {
    if let Some(thread) = THREADS[number as usize].get() {
        // One that has just started looks for tasks anyway.
        thread.unpark();
    }
}

/// Rests until somebody calls this thread, or until then. If `listens` is true, also until something happens outside. Gives
/// false if this thread has to look what there is to do. This one may not have the lock here.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_rest_until(until: i64, listens: bool) -> bool {
    let bell = BELL.get().filter(|_| listens);
    if bell.is_some_and(|bell| !bell.watch()) {
        return false;
    }
    let left = || match until {
        i64::MAX => i64::MAX,
        _ => until.saturating_sub(with_clock(|clock| clock.elapsed())),
    };
    match left() {
        i64::MAX => std::thread::park(),
        micros @ 1.. => {
            let time = Duration::from_micros(micros.unsigned_abs());
            on_time(time, std::thread::park_timeout);
        }
        _ => {}
    }
    if let Some(bell) = bell {
        bell.leave();
    }
    left() > 0 && !bell.is_some_and(|bell| bell.has_rung())
}
