//! Which task of a native program has its turn. The VM uses the same [`Schedule`], and `cns_tasks.c`
//! has the stacks and channels.
//!
//! A function that says that the current task has to wait has already noted what for.

use std::cell::RefCell;

use cns_vm::schedule::{MAIN, SHOWN, Schedule, TaskId, Waits};
use cns_vm::{Clock, TrapKind};

use crate::clock::{seed, with_clock};
use crate::{Frame, stop, stop_at, trace};

/// A task, as `cns.h` has it.
#[repr(C)]
pub struct Task {
    /// The innermost call, if this is not the current task.
    top: *const Frame,
    _limit: *const u8,
    _stack: *const u8,
    id: TaskId,
    /// Only C knows what else is in it.
    _hidden: [u8; 0],
}

struct Tasks {
    schedule: Schedule<*mut Task>,
    /// How many there may be besides the first one.
    most: usize,
}

thread_local! {
    static TASKS: RefCell<Option<Tasks>> = const { RefCell::new(None) };
}

/// Nothing in `work` may change to another task.
fn with<T>(work: impl FnOnce(&mut Tasks) -> T) -> T {
    TASKS.with_borrow_mut(|tasks| work(tasks.as_mut().expect("the program has tasks")))
}

/// The current task has to wait for this if `must` is true.
fn wait_if(must: bool, waits: Waits) -> bool {
    if must {
        with(|tasks| tasks.schedule.wait(waits));
    }
    must
}

fn time_is_up(duration: i64) -> bool {
    let now = with_clock(|clock| clock.elapsed());
    with(|tasks| tasks.schedule.time_is_up(duration, now))
}

impl Tasks {
    /// Starts a turn, and gives how long it is.
    fn turn(&mut self) -> i64 {
        let turn = self.schedule.turn();
        turn.map_or(i64::MAX, |turn| turn.try_into().unwrap_or(i64::MAX))
    }

    /// Lets those go on whose time has come.
    fn wake(&mut self, clock: &dyn Clock) {
        if self.schedule.next_alarm().is_some() {
            self.schedule.wake(clock.elapsed());
        }
    }

    /// Stops the program, as all tasks wait and nothing can change that.
    fn are_stuck(&self) -> ! {
        let calls = |index: usize| {
            let task = *self.schedule.own(index);
            // SAFETY: the task has not ended, and is not running. So C has written where it is.
            unsafe { trace((*task).top) }
        };
        let mut lines = calls(MAIN);
        for index in self.schedule.others().take(SHOWN) {
            lines.push("Also waiting:".to_string());
            lines.extend(calls(index));
        }
        stop_at(TrapKind::Stuck, lines)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_first_task(main: *mut Task, most: i64) {
    let tasks = Tasks {
        schedule: Schedule::new(main, seed()),
        most: most.try_into().unwrap_or(0),
    };
    TASKS.set(Some(tasks));
}

/// The task that has its turn now. Waits if none of them can go on yet.
#[unsafe(no_mangle)]
pub extern "C" fn cns_next_task(turn: &mut i64) -> *mut Task {
    with_clock(|clock| {
        with(|tasks| {
            tasks.wake(clock);
            while !tasks.schedule.pick() {
                match tasks.schedule.next_alarm() {
                    Some(time) => clock.wait_until(time),
                    None => tasks.are_stuck(),
                }
                tasks.wake(clock);
            }
            *turn = tasks.turn();
            *tasks.schedule.mine()
        })
    })
}

/// The current task goes on after the others, with a turn that is long enough for this.
#[unsafe(no_mangle)]
pub extern "C" fn cns_put_off(needs: i64) {
    with(|tasks| tasks.schedule.go_on_later(needs.unsigned_abs()));
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_must_wait_for_room() -> bool {
    let (is_full, too_many) = with(|tasks| {
        let too_many = tasks.schedule.count() >= tasks.most;
        (tasks.schedule.is_full(), too_many)
    });
    if !is_full && too_many {
        stop(TrapKind::TooManyTasks);
    }
    wait_if(is_full, Waits::ForRoom)
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_too_many_tasks() -> ! {
    stop(TrapKind::TooManyTasks)
}

/// Adds a task to the innermost scope.
///
/// # Safety
/// This has to be a task that stays where it is until it has ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_add_task(task: *mut Task, turn: &mut i64) {
    with(|tasks| {
        let id = tasks.schedule.new_id();
        // SAFETY: the caller promises that it is there, and nobody else uses it now.
        unsafe { (*task).id = id };
        tasks.schedule.add(id, task);
        if tasks.schedule.count() == 1 {
            // Until now, there was no reason for the turn to end.
            *turn = tasks.turn();
        }
    });
}

/// The current task is done.
#[unsafe(no_mangle)]
pub extern "C" fn cns_end_task() {
    with(|tasks| {
        let (_, _, ended) = tasks.schedule.end();
        tasks.schedule.tell(ended);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_open_limited(limit: i64) {
    if limit < 1 {
        stop(TrapKind::NoSuchLimit { limit });
    }
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    with(|tasks| tasks.schedule.open_scope(limit));
}

/// Closes the innermost scope, unless there are still tasks in it.
#[unsafe(no_mangle)]
pub extern "C" fn cns_must_join() -> bool {
    let has_tasks = with(|tasks| tasks.schedule.has_tasks());
    if !has_tasks {
        with(|tasks| tasks.schedule.close_scope());
    }
    wait_if(has_tasks, Waits::ForScope)
}

/// Stops all tasks in the innermost scope, and closes it. `stopped` may not call anything here.
#[unsafe(no_mangle)]
pub extern "C" fn cns_close_scope(stopped: extern "C" fn(*mut Task)) {
    with(|tasks| {
        let mut stopping = tasks.schedule.close_scope();
        while let Some((task, _)) = tasks.schedule.stop_next(&mut stopping) {
            stopped(task);
        }
    });
}

/// Stops a task, and those that it started. `stopped` may not call anything here.
///
/// # Safety
/// The task has to be there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_stop_task(task: *const Task, stopped: extern "C" fn(*mut Task)) {
    // SAFETY: the caller promises this.
    let id = unsafe { (*task).id };
    with(|tasks| {
        let mut stopping = tasks.schedule.stop(id);
        while let Some((task, _)) = tasks.schedule.stop_next(&mut stopping) {
            stopped(task);
        }
    });
}

/// The current task waits until another one is done, or forever if there is none.
///
/// # Safety
/// The task has to be there, or be missing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_wait_for_task(task: *const Task) {
    // SAFETY: the caller promises this.
    let id = unsafe { task.as_ref() }.map(|task| task.id);
    with(|tasks| {
        tasks.schedule.notify(id);
        tasks.schedule.wait(Waits::ForTask);
    });
}

/// The same, unless so much time has passed since this was first asked.
///
/// # Safety
/// As for `cns_wait_for_task`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_must_wait_for_task(task: *const Task, duration: i64) -> bool {
    let must = !time_is_up(duration);
    if must {
        // SAFETY: the caller promises the same.
        unsafe { cns_wait_for_task(task) };
    }
    must
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_must_wait_for_time(duration: i64) -> bool {
    wait_if(!time_is_up(duration), Waits::ForTime)
}

/// The current task no longer waits for a certain time.
#[unsafe(no_mangle)]
pub extern "C" fn cns_forget_alarm() {
    with(|tasks| tasks.schedule.forget_alarm());
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_wait_for_channel() {
    with(|tasks| tasks.schedule.wait(Waits::ForChannel));
}

/// A task no longer has to wait.
///
/// # Safety
/// The task has to be there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cns_wake_task(task: *const Task) {
    // SAFETY: the caller promises this.
    let id = unsafe { (*task).id };
    with(|tasks| tasks.schedule.enqueue(id.index));
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_no_such_size(size: i64) -> ! {
    stop(TrapKind::NoSuchSize { size })
}

#[unsafe(no_mangle)]
pub extern "C" fn cns_channel_closed() -> ! {
    stop(TrapKind::ChannelClosed)
}
