//! Which task of a native program has its turn, and what the tasks have to do with the network and
//! databases. The VM uses the same [`Schedule`] and [`Requests`], and `cns_tasks.c` has the stacks
//! and channels.
//!
//! A function that says that the current task has to wait has already noted what for.
//!
//! If several threads run tasks, C has a lock for all of this, and each thread has its own current task.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use cns_system::events::{Bell, ToProgram};
use cns_system::network::OnlyEvents;
use cns_vm::requests::Requests;
use cns_vm::schedule::{MAIN, NOBODY, SHOWN, Schedule, Stopping, TURN, TaskId, Waits};
use cns_vm::text::MakeText;
use cns_vm::{
    Clock, Databases, Input, LISTENING, Network, NoDatabases, NoInput, NoNetwork, Response,
    TrapKind,
};

use crate::bare::RealLines;
use crate::clock::{seed, threads, with_clock};
use crate::objects::{Charge, New};
use crate::{Failed, Here, be_last, leave, or_stop, report, stop, trace};

/// A task, as `cns.h` has it.
#[repr(C)]
pub struct Task {
    here: Here,
    _stack: *const u8,
    _worker: *const u8,
    id: TaskId,
    /// Only C knows what else is in it.
    _hidden: [u8; 0],
}

/// What C does for each task that is stopped. It may not call anything here.
type Stopped = extern "C" fn(*mut Task);

/// What a task runs.
type Run = extern "C-unwind" fn(*mut Task);

pub struct Tasks {
    pub schedule: Schedule<*mut Task>,
    /// How many there may be besides the first one.
    most: usize,
    pub requests: Requests<Charge>,
    pub network: Box<dyn Network>,
    pub databases: Rc<dyn Databases>,
    pub input: Box<dyn Input>,
    /// Only a program without a system has these.
    pub lines: Option<RealLines>,
    /// What comes next in looking for a task that can go on.
    next: Next,
}

/// The steps of looking for the next task. Between them, tasks that were stopped can be cleaned up.
/// All times are by `Clock::elapsed`.
#[derive(Clone, Copy)]
enum Next {
    /// Look at the clock, and wake those whose time has come.
    Wake,
    /// Give up requests that take too long.
    GiveUp(i64),
    /// Take what has happened outside.
    Take(i64),
    /// Pick one, or wait.
    Pick,
}

/// What came of it.
enum Found {
    Task(*mut Task),
    /// Some tasks were stopped, and have to be cleaned up before this goes on.
    Stopped,
    /// All tasks wait, and nothing can change that.
    Nothing,
}

unsafe extern "C-unwind" {
    /// Whether several threads run tasks. Without that, there is no lock.
    safe static cns_many: AtomicBool;
    safe fn cns_lock_far();
    safe fn cns_unlock_far();
    /// Gives back the lock, however often this thread has taken it.
    safe fn cns_let_go_of_lock();
    /// Whether another thread has stopped the current task. Then the schedule does not know it any more. Whoever asks has
    /// the lock.
    safe fn cns_is_stopped() -> bool;
}

pub fn are_shared() -> bool {
    // It is an ordinary one in C, but nobody writes it any more once there are several.
    cns_many.load(Ordering::Relaxed)
}

/// This thread will not go on with what it does with the tasks, and the others may still need the lock.
pub fn leave_to_others() {
    cns_let_go_of_lock();
}

/// Something that only one thread at a time uses, as C has a lock for it.
pub struct Locked<T>(RefCell<T>);

// SAFETY: whoever uses it has the lock, see `with` and `locked`. So whatever is in there has one user at a time. That is also
// so for all that others have of it, such as an `Rc`: none of that leaves these functions.
unsafe impl<T> Sync for Locked<T> {}

impl<T> Locked<T> {
    pub const fn new(value: T) -> Self {
        Locked(RefCell::new(value))
    }

    /// Nothing in `work` may change to another task, or stop the program.
    pub fn with<R>(&self, work: impl FnOnce(&mut T) -> R) -> R {
        let _lock = Lock::take();
        work(&mut self.0.borrow_mut())
    }
}

/// The lock, for as long as this is there, if there is one. A thread can take it several times.
pub struct Lock(bool);

impl Lock {
    pub fn take() -> Lock {
        let is_needed = are_shared();
        if is_needed {
            cns_lock_far();
        }
        Lock(is_needed)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if self.0 {
            cns_unlock_far();
        }
    }
}

static TASKS: Locked<Option<Tasks>> = Locked::new(None);

/// Whether there is something else to do than to go on with the current task. If several threads run tasks,
/// they look at this without the lock.
static IS_READY: AtomicBool = AtomicBool::new(false);
/// When something has to happen next: a task goes on that waits for a certain time, or the time for a request is up.
static NEXT_ALARM: AtomicI64 = AtomicI64::new(i64::MAX);
/// This rings when something has happened outside of the program.
static BELL: OnceLock<Arc<Bell>> = OnceLock::new();

thread_local! {
    /// Which task this thread runs, if there are several. Otherwise the schedule knows.
    static CURRENT: Cell<usize> = const { Cell::new(NOBODY) };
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

/// Nothing in `work` may change to another task, or stop the program.
pub fn with<T>(work: impl FnOnce(&mut Tasks) -> T) -> T {
    let _lock = Lock::take();
    locked(work)
}

/// The same for functions that C calls when it already has the lock. Taking it once more would cost more than most of them.
fn locked<T>(work: impl FnOnce(&mut Tasks) -> T) -> T {
    let mut tasks = TASKS.0.borrow_mut();
    let tasks = tasks.as_mut().expect("the program has tasks");
    if !are_shared() {
        return work(tasks);
    }
    tasks.schedule.go_on_as(CURRENT.get());
    let result = work(tasks);
    CURRENT.set(tasks.schedule.current_index());
    let is_ready = tasks.schedule.ready() != (0, 0) || tasks.requests.can_read(&*tasks.input);
    // Most of the time, both are as before. Writing them would make the other threads read them again.
    if IS_READY.load(Ordering::Relaxed) != is_ready {
        IS_READY.store(is_ready, Ordering::Relaxed);
    }
    let alarm = tasks.next_time().unwrap_or(i64::MAX);
    if NEXT_ALARM.load(Ordering::Relaxed) != alarm {
        NEXT_ALARM.store(alarm, Ordering::Relaxed);
    }
    result
}

/// Does something for the current task that it may have to wait for. Gives nothing if so, or if another thread has stopped
/// the task. In both cases, this keeps the lock, and C gives it back in `cns_wait_outside`. So nobody else can go on with
/// the task before it has really stopped here.
pub fn or_wait<T>(work: impl FnOnce(&mut Tasks) -> Result<T, Waits>) -> Option<T> {
    let lock = Lock::take();
    let result = match is_stopped() {
        true => None,
        false => locked(|tasks| {
            let result = work(tasks);
            result.map_err(|waits| tasks.schedule.wait(waits)).ok()
        }),
    };
    if result.is_none() {
        std::mem::forget(lock);
    }
    result
}

/// The current task has to wait for this if `must` is true.
fn wait_if(must: bool, waits: Waits) -> bool {
    if must {
        locked(|tasks| tasks.schedule.wait(waits));
    }
    must
}

fn time_is_up(duration: i64) -> bool {
    let now = with_clock(|clock| clock.elapsed());
    locked(|tasks| tasks.schedule.time_is_up(duration, now))
}

/// For whom the current task works.
pub enum WorksFor {
    Program,
    /// The method and path of a request that has no response yet.
    Request(String),
    /// Another thread has stopped it, and it has not noticed yet.
    Nobody,
}

/// Whether another thread has stopped the current task. Whoever asks has the lock.
pub fn is_stopped() -> bool {
    are_shared() && cns_is_stopped()
}

pub fn works_for() -> WorksFor {
    let _lock = Lock::take();
    if TASKS.0.borrow().is_none() {
        return WorksFor::Program;
    }
    if is_stopped() {
        return WorksFor::Nobody;
    }
    let request = locked(|tasks| {
        // The first task cannot be stopped without the program.
        let (task, _) = tasks.requests.answering(&tasks.schedule)?;
        let request = tasks.requests.request(&tasks.schedule)?;
        (task.index != MAIN).then(|| request.to_string())
    });
    request.map_or(WorksFor::Program, WorksFor::Request)
}

/// Whether the error in the current task is the first one for its request. Others can fail at the same moment in another
/// thread.
pub fn fails_first() -> bool {
    with(|tasks| tasks.requests.fails_first(&tasks.schedule))
}

/// Lets go of everything outside of the program. The network waits until the last responses are out.
pub fn close() {
    let _lock = Lock::take();
    if !are_shared() {
        let tasks = TASKS.0.take();
        return drop(tasks);
    }
    // The other threads can still use the tasks. They wait for the lock until all of this is gone.
    let outside = locked(|tasks| {
        let requests = std::mem::take(&mut tasks.requests);
        let network = std::mem::replace(&mut tasks.network, no_network());
        let databases = std::mem::replace(&mut tasks.databases, Rc::new(NoDatabases));
        (requests, network, databases)
    });
    drop(outside);
}

fn no_network() -> Box<dyn Network> {
    Box::new(NoNetwork("this program does not use the network"))
}

impl Tasks {
    /// Starts a turn, and gives how long it is.
    fn turn(&mut self) -> i64 {
        let turn = self.schedule.turn();
        turn.map_or(i64::MAX, |turn| turn.try_into().unwrap_or(i64::MAX))
    }

    /// When something happens next, whatever comes from outside.
    fn next_time(&self) -> Option<i64> {
        let alarm = self.schedule.next_alarm();
        alarm.into_iter().chain(self.requests.deadline()).min()
    }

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

    pub fn take_events(&mut self, now: i64) {
        self.requests.take_events(
            now,
            &mut self.schedule,
            &*self.network,
            &self.databases,
            &*self.input,
            &New,
        );
        if let Some(lines) = &self.lines {
            self.requests.take_interrupts(&mut self.schedule, lines);
        }
    }

    /// Goes on with looking for the next task, exactly as the VM does it.
    fn find(&mut self, clock: &dyn Clock, stopped: Stopped) -> Found {
        loop {
            match self.next {
                Next::Wake => {
                    let is_quiet = self.schedule.next_alarm().is_none() && self.requests.is_idle();
                    if is_quiet {
                        self.next = Next::Pick;
                        continue;
                    }
                    let now = clock.elapsed();
                    self.schedule.wake(now);
                    self.requests
                        .call_next(&mut self.schedule, &*self.databases);
                    self.next = Next::GiveUp(now);
                }
                Next::GiveUp(now) => match self.requests.give_up_late(now, &*self.network) {
                    Some(task) => {
                        self.stop(task, stopped);
                        return Found::Stopped;
                    }
                    None => self.next = Next::Take(now),
                },
                Next::Take(now) => {
                    self.take_events(now);
                    self.next = Next::Pick;
                }
                Next::Pick => {
                    self.next = Next::Wake;
                    if self.schedule.pick() {
                        return Found::Task(*self.schedule.mine());
                    }
                    if !self.wait_outside(clock) {
                        return Found::Nothing;
                    }
                }
            }
        }
    }

    /// Returns once one of the tasks may be able to go on, as all of them wait. Gives false if that
    /// cannot happen.
    fn wait_outside(&self, clock: &dyn Clock) -> bool {
        let until = self.next_time();
        if let Some(lines) = &self.lines
            && self.requests.need_lines()
        {
            lines.wait(until, clock);
            return true;
        }
        match self.requests.need_network() {
            true => self.network.wait(until, clock),
            false => until.map(|time| clock.wait_until(time)).is_some(),
        }
    }

    /// Stops a task, and those that it started.
    fn stop(&mut self, id: TaskId, stopped: Stopped) {
        let stopping = self.schedule.stop(id);
        self.stop_all(stopping, stopped);
    }

    fn stop_all(&mut self, mut stopping: Stopping, stopped: Stopped) {
        while let Some((task, links)) = self.schedule.stop_next(&mut stopping) {
            self.requests
                .let_go(links, &*self.network, &*self.databases);
            stopped(task);
        }
    }

    /// The calls of all tasks that wait, for the report.
    fn waiting(&self) -> Vec<String> {
        let calls = |index: usize| {
            let task = *self.schedule.own(index);
            // SAFETY: the task has not ended, and is not running. So this says where it is.
            unsafe { trace((*task).here.top, true) }
        };
        let mut lines = calls(MAIN);
        for index in self.schedule.others().take(SHOWN) {
            lines.push("Also waiting:".to_string());
            lines.extend(calls(index));
        }
        if self.requests.are_expected() {
            lines.push(LISTENING.to_string());
        }
        lines
    }
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_first_task(main: *mut Task, most: i64) {
    let tasks = Tasks {
        schedule: Schedule::new(main, seed()),
        most: most.try_into().unwrap_or(0),
        requests: Requests::default(),
        network: no_network(),
        databases: Rc::new(NoDatabases),
        input: Box::new(NoInput),
        lines: None,
        next: Next::Wake,
    };
    TASKS.0.replace(Some(tasks));
}

/// The program is over. Whatever still arrives is freed.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_close_tasks() {
    with(|tasks| {
        let links = std::mem::take(tasks.schedule.links());
        tasks
            .requests
            .let_go(links, &*tasks.network, &*tasks.databases);
    });
    close();
}

/// The task that has its turn now. Waits if none of them can go on yet. Gives nothing if some were
/// stopped, which have to be cleaned up before the next call.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_next_task(turn: &mut i64, stopped: Stopped) -> *mut Task {
    let found = with_clock(|clock| {
        locked(|tasks| {
            let found = tasks.find(clock, stopped);
            if let Found::Task(_) = found {
                *turn = tasks.turn();
            }
            found
        })
    });
    match found {
        Found::Task(task) => task,
        Found::Stopped => std::ptr::null_mut(),
        Found::Nothing => cns_all_wait(),
    }
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_all_wait() -> ! {
    be_last();
    report(&TrapKind::Stuck, locked(|tasks| tasks.waiting()));
    leave(3)
}

/// The same for one of several threads, which has the lock. Gives nothing if there is no task for it now. It says how many
/// are left, for any thread and only for the first one.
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
        micros @ 1.. => std::thread::park_timeout(Duration::from_micros(micros.unsigned_abs())),
        _ => {}
    }
    if let Some(bell) = bell {
        bell.leave();
    }
    left() > 0 && !bell.is_some_and(|bell| bell.has_rung())
}

/// Calls what a task has to run. Gives true if an error has ended its request.
///
/// # Safety
/// Only the C that has made the task may call this, on its stack.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_fails(run: Run, task: *mut Task) -> bool {
    match catch_unwind(AssertUnwindSafe(|| run(task))) {
        Ok(()) => false,
        Err(why) if Failed::is(&*why) => true,
        // This is a mistake in here, and was already shown.
        Err(_) => leave(3),
    }
}

/// Ends the request that the current task works for, and stops all tasks that do so.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_give_up(stopped: Stopped) {
    locked(|tasks| {
        if let Some((task, id)) = tasks.requests.answering(&tasks.schedule) {
            let response = Response::empty(500);
            tasks.requests.respond(id, response, &*tasks.network);
            tasks.stop(task, stopped);
        }
    });
}

/// The current task goes on after the others, with a turn that is long enough for this.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_put_off(needs: i64) {
    locked(|tasks| tasks.schedule.go_on_later(needs.unsigned_abs()));
}

/// The current task goes on in another thread than the first one.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_leave_first() {
    locked(|tasks| tasks.schedule.leave_first());
}

/// Whether the current task has to wait before it can start another one, which needs this much
/// memory.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_must_wait_for_room(needs: usize) -> bool {
    let problem = locked(|tasks| {
        let schedule = &mut tasks.schedule;
        if schedule.is_full() {
            return Ok(true);
        }
        let problem = if schedule.count() >= tasks.most {
            TrapKind::TooManyTasks
        } else if needs > New.left() {
            TrapKind::OutOfMemory
        } else {
            return Ok(false);
        };
        // A server that has too much to do goes on when there is less.
        match schedule.links().listens.is_some() && schedule.has_tasks() {
            true => Ok(true),
            false => Err(problem),
        }
    });
    wait_if(or_stop(problem), Waits::ForRoom)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_too_many_tasks() -> ! {
    stop(TrapKind::TooManyTasks)
}

/// Adds a task to the innermost scope.
///
/// # Safety
/// This has to be a task that stays where it is until it has ended.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_add_task(task: *mut Task, turn: &mut i64, stays: bool) {
    locked(|tasks| {
        let id = tasks.schedule.new_id();
        // SAFETY: the caller promises that it is there, and nobody else uses it now.
        unsafe { (*task).id = id };
        tasks.schedule.add(id, task, stays);
        if tasks.schedule.count() == 1 {
            // Until now, there was no reason for the turn to end.
            *turn = tasks.turn();
        }
    });
}

/// The current task is done.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_end_task() {
    locked(|tasks| {
        let (_, links, ended) = tasks.schedule.end();
        tasks
            .requests
            .let_go(links, &*tasks.network, &*tasks.databases);
        tasks.schedule.tell(ended);
    });
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_add_scope(limit: i64) {
    if limit < 1 {
        stop(TrapKind::NoSuchLimit { limit });
    }
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    locked(|tasks| tasks.schedule.open_scope(limit));
}

/// Closes the innermost scope, unless there are still tasks in it.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_must_join() -> bool {
    let has_tasks = locked(|tasks| tasks.schedule.has_tasks());
    if !has_tasks {
        locked(|tasks| tasks.schedule.close_scope());
    }
    wait_if(has_tasks, Waits::ForScope)
}

/// Stops all tasks in the innermost scope, and closes it.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_close_scope(stopped: Stopped) {
    locked(|tasks| {
        let stopping = tasks.schedule.close_scope();
        tasks.stop_all(stopping, stopped);
    });
}

/// Stops a task, and those that it started.
///
/// # Safety
/// The task has to be there.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_stop_task(task: *const Task, stopped: Stopped) {
    // SAFETY: the caller promises this.
    let id = unsafe { (*task).id };
    locked(|tasks| tasks.stop(id, stopped));
}

/// The current task waits until another one is done, or forever if there is none.
///
/// # Safety
/// The task has to be there, or be missing.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_wait_for_task(task: *const Task) {
    // SAFETY: the caller promises this.
    let id = unsafe { task.as_ref() }.map(|task| task.id);
    locked(|tasks| {
        tasks.schedule.notify(id);
        tasks.schedule.wait(Waits::ForTask);
    });
}

/// The same, unless so much time has passed since this was first asked.
///
/// # Safety
/// As for `cns_wait_for_task`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_must_wait_for_task(task: *const Task, duration: i64) -> bool {
    let must = !time_is_up(duration);
    if must {
        // SAFETY: the caller promises the same.
        unsafe { cns_wait_for_task(task) };
    }
    must
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_must_wait_for_time(duration: i64) -> bool {
    wait_if(!time_is_up(duration), Waits::ForTime)
}

/// The current task no longer waits for a certain time.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_forget_alarm() {
    locked(|tasks| tasks.schedule.forget_alarm());
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_wait_for_channel() {
    locked(|tasks| tasks.schedule.wait(Waits::ForChannel));
}

/// A task no longer has to wait.
///
/// # Safety
/// The task has to be there.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn cns_wake_task(task: *const Task) {
    // SAFETY: the caller promises this.
    let id = unsafe { (*task).id };
    locked(|tasks| tasks.schedule.enqueue(id.index));
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_no_such_size(size: i64) -> ! {
    stop(TrapKind::NoSuchSize { size })
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_channel_closed() -> ! {
    stop(TrapKind::ChannelClosed)
}
