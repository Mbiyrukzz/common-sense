//! Tasks: calls that take turns.
//!
//! Each task has registers and calls of its own. The VM works with those of one
//! task at a time, and swaps them when its turn is over. That happens when the
//! task has to wait, or when it has made a certain number of calls, backward jumps
//! and uses of channels. All of this is in one thread, and nothing but the [`Order`]
//! and the clock decide who is next. With a simulated clock, a run can be repeated
//! exactly.

use std::collections::{BTreeMap, VecDeque};
use std::rc::{Rc, Weak};

use cns_bytecode::{ArgsIdx, Effect, Files, Function, Instr, Ty};

use crate::channel::Channel;
use crate::heap::{Given, Handle, Object, Results, Slot, Text, give, object};
use crate::random::Random;
use crate::requests::Links;
use crate::word::Word;
use crate::{Call, Caller, Host, Stop, TrapKind, Vm};

/// How many calls, backward jumps and uses of channels a turn has, if nothing else
/// is asked for.
const TURN: u64 = 1_000;

/// The first task, which runs the entry function.
const MAIN: usize = 0;

/// How many of the tasks that wait are shown if all of them do.
const SHOWN: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskId {
    index: usize,
    /// Indexes are used again after a task has ended, but this is not.
    stamp: u64,
}

/// Where a task is in the code.
#[derive(Clone, Copy)]
pub struct At<'m> {
    pub func: &'m Function,
    /// The next instruction.
    pub pc: usize,
    /// Where the current call's registers start.
    pub base: Files<usize>,
}

impl At<'_> {
    /// How many registers all active calls use.
    fn registers(&self) -> usize {
        self.base.total() + self.func.regs.count().total()
    }
}

#[derive(Default)]
pub struct Stack<'m> {
    /// The word registers of every active call, one window after another.
    /// Behind these is whatever earlier calls left.
    pub words: Vec<Word>,
    /// The same for objects. Behind the windows there is always `None`, as
    /// each call frees its own when it returns.
    pub objects: Vec<Slot>,
    pub callers: Vec<Caller<'m>>,
}

impl Stack<'_> {
    /// The registers of the innermost call, which is `at`.
    pub fn window(&mut self, at: At) -> (&mut [Word], &mut [Slot]) {
        (
            &mut self.words[at.base.words..],
            &mut self.objects[at.base.objects..],
        )
    }

    /// Sends the values in registers of the innermost call, which is `at`.
    fn send(&mut self, at: At, values: ArgsIdx, channel: &Channel) -> Result<(), TrapKind> {
        let given = Given {
            words: &self.words[at.base.words..],
            objects: &mut self.objects[at.base.objects..],
            regs: &at.func.args[values.idx()..][..channel.width().total()],
        };
        channel.push(given)
    }

    /// Writes an Option with the next value. There has to be one.
    fn receive(&mut self, at: At, results: ArgsIdx, channel: &Channel) {
        let results = &at.func.args[results.idx()..][..1 + channel.width().total()];
        let (words, objects) = self.window(at);
        words[results[0].w()] = 0.into();
        channel.pop(words, objects, &results[1..]);
    }
}

/// Why a turn is over.
pub enum Pause {
    Trap(TrapKind),
    /// The instruction needs more than what is left for this turn. It has done
    /// nothing yet.
    Spent(u64),
    /// The instruction before `pc` is about tasks, or uses the network or a database. The main
    /// loop would be slower if it had to hand it over.
    Task,
    /// The first call of the task returned these values.
    Done(ArgsIdx),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Waits {
    /// It has its turn, or is in the queue for one.
    No,
    /// Only for its alarm.
    ForTime,
    ForTask,
    /// For all tasks in its innermost scope.
    ForScope,
    /// To send or receive something.
    ForChannel,
    /// To start another task in its innermost scope, which has a limit.
    ForRoom,
    /// For a request or an answer, also from a database.
    ForNetwork,
    /// For others who change the same database.
    ForDatabase,
}

/// A moment at which a task goes on, whatever it waits for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Alarm {
    /// By `Clock::elapsed`.
    time: i64,
    /// At the same time, those that were set first go first.
    number: u64,
}

struct Task<'m> {
    stamp: u64,
    /// The next two are up to date only while another task has its turn. An
    /// instruction that has to wait runs again when the wait is over.
    stack: Stack<'m>,
    at: At<'m>,
    waits: Waits,
    /// Set when an instruction that waits for some time first runs, and gone when
    /// it is over.
    alarm: Option<Alarm>,
    /// Whether the instruction waits, or has waited, for others who change a database.
    in_line: bool,
    /// How much the next instruction takes from the budget.
    needs: u64,
    /// The open scopes, innermost last.
    scopes: Vec<Scope>,
    /// Who waits for this task, if somebody does.
    waiter: Option<TaskId>,
    /// Only missing for the first task.
    origin: Option<Origin<'m>>,
    links: Links,
}

struct Scope {
    /// The tasks that have not ended.
    tasks: Vec<usize>,
    /// How many there may be.
    limit: usize,
}

impl Scope {
    fn is_full(&self) -> bool {
        self.tasks.len() >= self.limit
    }
}

/// Where a task comes from.
struct Origin<'m> {
    /// The task that started it. That cannot end before this one.
    parent: usize,
    /// Which of its scopes this is in, and the position in there.
    scope: usize,
    place: usize,
    handle: Weak<Object>,
    /// The instruction after the one that started it.
    func: &'m Function,
    pc: usize,
    /// How many calls there were around that function.
    depth: usize,
}

pub struct Tasks<'m> {
    all: Vec<Option<Task<'m>>>,
    /// The indexes in `all` that are empty.
    free: Vec<usize>,
    /// Who gets a turn. Can still name tasks that were cancelled.
    ready: VecDeque<TaskId>,
    /// The alarms of all tasks that are waiting.
    alarms: BTreeMap<Alarm, usize>,
    alarm_count: u64,
    /// Who has its turn.
    current: usize,
    /// How many tasks there are, without the first one.
    count: usize,
    stamps: u64,
    /// What all tasks except the current one have in use.
    calls: usize,
    registers: usize,
    order: Order,
    /// Those that wait for others who change a database, in the order in which they came. Can
    /// still name tasks that do something else now.
    line: Vec<TaskId>,
    /// How many transactions were over when these last had a turn.
    seen_over: u64,
}

impl<'m> Tasks<'m> {
    pub fn new(entry: &'m Function, seed: Option<u64>) -> Self {
        let main = Task {
            stamp: 0,
            stack: Stack::default(),
            at: At {
                func: entry,
                pc: 0,
                base: Files::default(),
            },
            waits: Waits::No,
            alarm: None,
            in_line: false,
            needs: 0,
            scopes: Vec::new(),
            waiter: None,
            origin: None,
            links: Links::default(),
        };
        Tasks {
            all: vec![Some(main)],
            free: Vec::new(),
            ready: VecDeque::new(),
            alarms: BTreeMap::new(),
            alarm_count: 0,
            current: MAIN,
            count: 0,
            stamps: 0,
            calls: 0,
            registers: 0,
            order: Order::new(seed),
            line: Vec::new(),
            seen_over: 0,
        }
    }

    fn task(&self, index: usize) -> &Task<'m> {
        self.all[index].as_ref().expect("the task has not ended")
    }

    fn task_mut(&mut self, index: usize) -> &mut Task<'m> {
        self.all[index].as_mut().expect("the task has not ended")
    }

    fn current(&mut self) -> &mut Task<'m> {
        self.task_mut(self.current)
    }

    fn id(&self, index: usize) -> TaskId {
        TaskId {
            index,
            stamp: self.task(index).stamp,
        }
    }

    /// Gives nothing if the task has ended.
    fn find(&mut self, id: TaskId) -> Option<&mut Task<'m>> {
        let task = self.all[id.index].as_mut();
        task.filter(|task| task.stamp == id.stamp)
    }

    fn is_there(&self, id: TaskId) -> bool {
        let task = self.all[id.index].as_ref();
        task.is_some_and(|task| task.stamp == id.stamp)
    }

    /// The current task.
    pub fn me(&self) -> TaskId {
        self.id(self.current)
    }

    /// What the current task has to do with the network.
    pub fn links(&mut self) -> &mut Links {
        &mut self.current().links
    }

    /// The task that took a request for which the current one works, if there is one,
    /// and which request that is.
    pub fn answering(&self) -> Option<(TaskId, u64)> {
        let mut index = self.current;
        loop {
            let task = self.task(index);
            if let Some(request) = task.links.answers {
                return Some((self.id(index), request));
            }
            index = task.origin.as_ref()?.parent;
        }
    }

    /// Something has arrived for a task, which may be waiting for it.
    pub fn arrived(&mut self, id: TaskId) {
        if self
            .find(id)
            .is_some_and(|task| task.waits == Waits::ForNetwork)
        {
            self.enqueue(id.index);
        }
    }

    /// True once this much time has passed since the current instruction first ran.
    /// Otherwise there is an alarm for it, and the instruction has to wait.
    pub fn time_is_up(&mut self, duration: i64, now: i64) -> bool {
        let alarm = self.current().alarm.unwrap_or_else(|| {
            self.alarm_count += 1;
            Alarm {
                time: now.saturating_add(duration),
                number: self.alarm_count,
            }
        });
        let is_up = alarm.time <= now;
        self.current().alarm = (!is_up).then_some(alarm);
        is_up
    }

    /// The current instruction no longer has to wait.
    pub fn forget_alarm(&mut self) {
        self.current().alarm = None;
    }

    /// Whether the current instruction has already waited for others who change a database.
    pub fn is_in_line(&mut self) -> bool {
        self.current().in_line
    }

    /// The current task is told when a transaction is over.
    pub fn stand_in_line(&mut self) {
        self.current().in_line = true;
        self.line.push(self.me());
    }

    /// The current task has asked a database, and will not have to try again.
    pub fn has_asked(&mut self) {
        self.current().in_line = true;
    }

    /// The current instruction has got its turn, or gives up.
    pub fn leave_line(&mut self) {
        let task = self.current();
        task.in_line = false;
        task.alarm = None;
    }

    /// Lets those in line try again if a transaction is over since they last did. They keep
    /// their order.
    fn call_next(&mut self, over: u64) {
        if self.line.is_empty() || std::mem::replace(&mut self.seen_over, over) == over {
            return;
        }
        for id in std::mem::take(&mut self.line) {
            let waits = self.find(id).map(|task| task.waits);
            if waits == Some(Waits::ForDatabase) {
                self.enqueue(id.index);
            }
        }
    }

    /// Lets the current task know when this one is done.
    fn notify(&mut self, id: Option<TaskId>) {
        let me = self.me();
        // If it was cancelled, or somebody else has its results, it is never done.
        // Compiled programs do not wait for such a task.
        if let Some(task) = id.and_then(|id| self.find(id)) {
            task.waiter = Some(me);
        }
    }

    /// Puts a task at the end of the queue.
    fn enqueue(&mut self, index: usize) {
        let task = self.task_mut(index);
        task.waits = Waits::No;
        if let Some(alarm) = task.alarm {
            self.alarms.remove(&alarm);
        }
        // Keeps those that were cancelled from piling up.
        if self.ready.len() > 2 * self.count + 16 {
            let all = &self.all;
            self.ready.retain(|id| {
                let task = all[id.index].as_ref();
                task.is_some_and(|task| task.stamp == id.stamp)
            });
        }
        self.ready.push_back(self.id(index));
    }

    /// Takes the task out of the queue that is next.
    fn pick(&mut self) -> Option<usize> {
        while !self.ready.is_empty() {
            let place = self.order.pick(self.ready.len());
            let id = match place {
                0 => self.ready.pop_front(),
                _ => self.ready.swap_remove_back(place),
            };
            if let Some(id) = id
                && self.find(id).is_some()
            {
                return Some(id.index);
            }
        }
        None
    }

    fn add(&mut self, task: Task<'m>) -> usize {
        self.count += 1;
        self.registers += task.at.registers();
        match self.free.pop() {
            Some(index) => {
                self.all[index] = Some(task);
                index
            }
            None => {
                self.all.push(Some(task));
                self.all.len() - 1
            }
        }
    }

    fn remove(&mut self, index: usize) -> Task<'m> {
        self.count -= 1;
        self.free.push(index);
        let task = self.all[index].take().expect("the task has not ended");
        if let Some(alarm) = task.alarm {
            self.alarms.remove(&alarm);
        }
        task
    }

    /// Takes a task that has ended out of its scope. The one that opened the scope may
    /// be waiting for that, to start another one or to close the scope.
    fn leave_scope(&mut self, origin: &Origin) {
        let parent = self.task_mut(origin.parent);
        let innermost = origin.scope + 1 == parent.scopes.len();
        let scope = &mut parent.scopes[origin.scope];
        scope.tasks.swap_remove(origin.place);
        // The last one is now where this one was.
        let moved = scope.tasks.get(origin.place).copied();
        let goes_on = innermost
            && match parent.waits {
                Waits::ForScope => scope.tasks.is_empty(),
                Waits::ForRoom => !scope.is_full(),
                _ => false,
            };
        if let Some(moved) = moved
            && let Some(other) = &mut self.task_mut(moved).origin
        {
            other.place = origin.place;
        }
        if goes_on {
            self.enqueue(origin.parent);
        }
    }

    /// To be called when the first task is over.
    fn check_nothing_left(&self) {
        assert_eq!(self.count, 0, "some tasks have not ended");
        assert_eq!((self.calls, self.registers), (0, 0));
        assert!(self.alarms.is_empty(), "some alarms are left");
    }

    /// The active calls of a task that is about to run the instruction at `pc`,
    /// innermost first, and then those that led to the task.
    fn trace(&self, index: usize, pc: usize) -> Vec<Call<'m>> {
        let mut task = self.task(index);
        let mut trace = vec![Call {
            func: task.at.func,
            pc,
            started_task: false,
        }];
        let mut depth = task.stack.callers.len();
        loop {
            let callers = task.stack.callers[..depth].iter().rev();
            trace.extend(callers.map(|caller| Call {
                func: caller.func,
                pc: caller.pc - 1,
                started_task: false,
            }));
            let Some(origin) = &task.origin else {
                return trace;
            };
            trace.push(Call {
                func: origin.func,
                pc: origin.pc - 1,
                started_task: true,
            });
            task = self.task(origin.parent);
            depth = origin.depth;
        }
    }
}

impl<'m> Vm<'m, '_> {
    pub fn run(mut self, entry: &'m Function) -> Result<(), Stop<'m>> {
        self.reserve(entry.regs.count());
        let used = self.meter.used();
        let mut at = self.tasks.task(MAIN).at;
        loop {
            let result = match self.turn(&mut at) {
                Pause::Trap(kind) => Err(kind),
                Pause::Spent(amount) => self.spent(amount, &mut at),
                Pause::Task => self.task(&mut at),
                Pause::Done(_) if self.tasks.current == MAIN => {
                    if cfg!(debug_assertions) {
                        self.stack = Stack::default();
                        let links = std::mem::take(self.tasks.links());
                        self.let_go(links);
                        self.tasks.check_nothing_left();
                        assert!(self.requests.is_idle(), "some requests are left");
                        assert_eq!(self.meter.used(), used, "some memory was not freed");
                    }
                    return Ok(());
                }
                Pause::Done(values) => self.finish(values, &mut at),
            };
            if let Err(kind) = result
                && let Err(stop) = self.contain(kind, &mut at)
            {
                return Err(stop);
            }
        }
    }

    /// Ends only the request for which the current task works, if it has such an
    /// error and whoever runs the program wants that. The others go on.
    #[cold]
    fn contain(&mut self, kind: TrapKind, at: &mut At<'m>) -> Result<(), Stop<'m>> {
        // The other tasks would fail with the same.
        let is_for_all = matches!(
            kind,
            TrapKind::Stuck | TrapKind::BudgetSpent | TrapKind::Output(_)
        );
        let stop = self.stop(kind, *at);
        if is_for_all || stop.request.is_none() {
            return Err(stop);
        }
        let Some((task, request)) = self.tasks.answering() else {
            return Err(stop);
        };
        let Some(failed) = &mut self.host.failed else {
            return Err(stop);
        };
        failed(&stop.trap(self.module));
        self.give_up(task, request);
        self.next(at).map_err(|kind| self.stop(kind, *at))
    }

    fn stop(&mut self, kind: TrapKind, at: At<'m>) -> Stop<'m> {
        if !matches!(kind, TrapKind::Stuck) {
            self.set_aside(at);
            return Stop {
                kind,
                calls: self.tasks.trace(self.tasks.current, at.pc - 1),
                waiting: Vec::new(),
                request: self.request(),
                listening: false,
            };
        }
        let tasks = &self.tasks;
        let trace = |index: usize| tasks.trace(index, tasks.task(index).at.pc);
        let others = (0..tasks.all.len()).filter(|&i| i != MAIN && tasks.all[i].is_some());
        Stop {
            kind,
            calls: trace(MAIN),
            waiting: others.take(SHOWN).map(trace).collect(),
            request: None,
            listening: self.requests.are_expected(),
        }
    }

    /// Keeps what the current task needs to go on later.
    fn set_aside(&mut self, at: At<'m>) {
        self.tasks.calls += self.stack.callers.len();
        self.tasks.registers += at.registers();
        let stack = std::mem::take(&mut self.stack);
        let task = self.tasks.current();
        (task.stack, task.at) = (stack, at);
    }

    /// Gives a turn to the next task in the queue. The current one has been set
    /// aside, or has ended.
    fn next(&mut self, at: &mut At<'m>) -> Result<(), TrapKind> {
        self.wake();
        self.tasks.current = loop {
            if let Some(index) = self.tasks.pick() {
                break index;
            }
            self.wait_outside()?;
            self.wake();
        };
        let task = self.tasks.current();
        self.stack = std::mem::take(&mut task.stack);
        *at = task.at;
        let needs = std::mem::take(&mut task.needs);
        self.tasks.calls -= self.stack.callers.len();
        self.tasks.registers -= at.registers();
        self.share_room();
        self.start_turn(needs);
        Ok(())
    }

    /// Returns once one of the tasks may be able to go on, as all of them wait.
    fn wait_outside(&self) -> Result<(), TrapKind> {
        let alarm = self.tasks.alarms.first_key_value();
        let alarm = alarm.map(|(alarm, _)| alarm.time);
        let until = alarm.into_iter().chain(self.requests.deadline()).min();
        let Host { network, clock, .. } = self.host;
        let goes_on = match self.requests.need_network() {
            true => network.wait(until, clock),
            false => until.map(|time| clock.wait_until(time)).is_some(),
        };
        goes_on.then_some(()).ok_or(TrapKind::Stuck)
    }

    /// Puts all tasks in the queue whose alarm is due, or for which something has
    /// arrived.
    fn wake(&mut self) {
        if self.tasks.alarms.is_empty() && self.requests.is_idle() {
            return;
        }
        let now = self.host.clock.elapsed();
        while let Some((alarm, &index)) = self.tasks.alarms.first_key_value()
            && alarm.time <= now
        {
            self.tasks.enqueue(index);
        }
        self.tasks.call_next(self.host.databases.count_over());
        self.look_outside(now);
    }

    fn time_is_up(&mut self, duration: i64) -> bool {
        self.tasks.time_is_up(duration, self.host.clock.elapsed())
    }

    /// Works out what the current task may use, given what the others have.
    fn share_room(&mut self) {
        let (calls, registers) = (self.tasks.calls, self.tasks.registers);
        self.max_calls = self.limits.max_calls.saturating_sub(calls);
        self.max_registers = self.limits.max_registers.saturating_sub(registers);
    }

    /// Starts a turn in which there is enough for an instruction that `needs`
    /// some of the budget. Without other tasks it does not have to end.
    fn start_turn(&mut self, needs: u64) {
        let all = self.budget + self.later;
        self.budget = match self.tasks.count {
            0 => all,
            _ => self.tasks.order.turn().max(needs).min(all),
        };
        self.later = all - self.budget;
    }

    /// How much of the budget there still is.
    pub fn steps_left(&self) -> u64 {
        self.budget + self.later
    }

    /// Takes something from the budget that has already happened. The turn can be over because
    /// of that.
    pub fn pay(&mut self, amount: u64) {
        let left = self.steps_left().saturating_sub(amount);
        self.budget = self.budget.saturating_sub(amount);
        self.later = left - self.budget;
    }

    fn spent(&mut self, amount: u64, at: &mut At<'m>) -> Result<(), TrapKind> {
        if amount > self.budget + self.later {
            return Err(TrapKind::BudgetSpent);
        }
        // The instruction runs again in the next turn.
        at.pc -= 1;
        self.set_aside(*at);
        self.tasks.current().needs = amount;
        self.tasks.enqueue(self.tasks.current);
        self.next(at)
    }

    /// Lets the other tasks go on until what the current instruction needs has
    /// happened. It runs again after that.
    pub fn wait(&mut self, waits: Waits, at: &mut At<'m>) -> Result<(), TrapKind> {
        at.pc -= 1;
        self.set_aside(*at);
        let task = self.tasks.current();
        task.waits = waits;
        if let Some(alarm) = task.alarm {
            self.tasks.alarms.insert(alarm, self.tasks.current);
        }
        self.next(at)
    }

    /// Runs one of the instructions for tasks, or one that uses the network. Kept out
    /// of the main loop, like everything here.
    fn task(&mut self, at: &mut At<'m>) -> Result<(), TrapKind> {
        let instr = at.func.code[at.pc - 1];
        // A turn can also end before any of these. Channels and the network are where
        // tasks meet, so this is where their order makes a difference.
        if let Instr::Spawn { .. }
        | Instr::Send { .. }
        | Instr::Receive { .. }
        | Instr::Close { .. }
        | Instr::Native { .. } = instr
        {
            let Some(left) = self.budget.checked_sub(1) else {
                return self.spent(1, at);
            };
            self.budget = left;
        }
        match instr {
            Instr::OpenScope {} => self.open_scope(usize::MAX),
            Instr::OpenLimited { limit } => {
                let limit = self.stack.words[at.base.words + limit.w()].int();
                if limit < 1 {
                    return Err(TrapKind::NoSuchLimit { limit });
                }
                self.open_scope(usize::try_from(limit).unwrap_or(usize::MAX));
            }
            Instr::Spawn { dst, func, args } => {
                let scope = self.tasks.current().scopes.last();
                if scope.is_some_and(Scope::is_full) {
                    return self.wait(Waits::ForRoom, at);
                }
                let handle = match self.spawn(&self.funcs[func.idx()], args, *at) {
                    // A server that has too much to do goes on when there is less.
                    Err(TrapKind::TooManyTasks | TrapKind::OutOfMemory) if self.is_busy() => {
                        return self.wait(Waits::ForRoom, at);
                    }
                    handle => handle?,
                };
                self.stack.objects[at.base.objects + dst.o()] = handle;
            }
            Instr::Wait { task, results } => {
                let slot = at.base.objects + task.o();
                let handle = object(&self.stack.objects[slot]).handle();
                let Some(values) = handle.take() else {
                    self.tasks.notify(handle.task);
                    return self.wait(Waits::ForTask, at);
                };
                self.stack.objects[slot] = None;
                let regs = &at.func.args[results.idx()..];
                let (words, objects) = regs.split_at(values.words.len());
                for (word, reg) in values.words.iter().zip(words) {
                    self.stack.words[at.base.words + reg.w()] = *word;
                }
                for (value, reg) in values.objects.into_iter().zip(objects) {
                    self.stack.objects[at.base.objects + reg.o()] = value;
                }
            }
            Instr::JoinScope {} => {
                let scopes = &mut self.tasks.current().scopes;
                if scopes.last().is_some_and(|scope| !scope.tasks.is_empty()) {
                    return self.wait(Waits::ForScope, at);
                }
                scopes.pop();
            }
            Instr::CancelScope {} => {
                if let Some(scope) = self.tasks.current().scopes.pop() {
                    self.cancel(scope.tasks);
                }
            }
            Instr::Cancel { task } => {
                let slot = self.stack.objects[at.base.objects + task.o()].take();
                // A task cannot get hold of itself or of one that led to it: who
                // has a Task can only give it to tasks that start later.
                if let Some(id) = object(&slot).handle().task {
                    self.end(id);
                }
            }
            Instr::WaitAtMost {
                done,
                task,
                duration,
            } => {
                let handle = object(&self.stack.objects[at.base.objects + task.o()]).handle();
                let (is_done, id) = (handle.is_done(), handle.task);
                let duration = self.stack.words[at.base.words + duration.w()].int();
                if is_done {
                    self.tasks.current().alarm = None;
                } else if !self.time_is_up(duration) {
                    self.tasks.notify(id);
                    return self.wait(Waits::ForTask, at);
                }
                self.stack.words[at.base.words + done.w()] = is_done.into();
            }
            Instr::Sleep { duration } => {
                let duration = self.stack.words[at.base.words + duration.w()].int();
                if !self.time_is_up(duration) {
                    return self.wait(Waits::ForTime, at);
                }
            }
            Instr::NewChannel { dst, size } => {
                let size = self.stack.words[at.base.words + size.w()].int();
                if size < 1 {
                    return Err(TrapKind::NoSuchSize { size });
                }
                let Ty::Collection(ty) = at.func.regs.objects[dst.o()] else {
                    unreachable!("verified to be a Channel");
                };
                let width = self.collections[ty.idx()].parts().count();
                let size = usize::try_from(size).unwrap_or(usize::MAX);
                let channel = Channel::new(size, width, &self.meter)?;
                let channel = Object::Channel(Box::new(channel));
                self.stack.objects[at.base.objects + dst.o()] = channel.into();
            }
            Instr::Send { channel, values } => {
                let channel = self.stack.objects[at.base.objects + channel.o()].clone();
                let channel = object(&channel).channel();
                if channel.is_closed() {
                    return Err(TrapKind::ChannelClosed);
                }
                if channel.is_full() {
                    return self.wait_for(channel, at);
                }
                self.stack.send(*at, values, channel)?;
                // Somebody who waits to receive gets the value at once. If they only
                // got a turn to look for it, they could be cancelled before that, and
                // the others would not know that it is there.
                if let Some(index) = self.next_waiting(channel) {
                    let task = self.tasks.task_mut(index);
                    let Instr::Receive { results, .. } = task.at.func.code[task.at.pc] else {
                        unreachable!("nobody waits to send if there is room");
                    };
                    task.stack.receive(task.at, results, channel);
                    task.at.pc += 1;
                    self.tasks.enqueue(index);
                }
            }
            Instr::Receive {
                channel: from,
                results,
            } => {
                let channel = self.stack.objects[at.base.objects + from.o()].clone();
                let channel = object(&channel).channel();
                if !channel.is_empty() {
                    self.stack.receive(*at, results, channel);
                    // This made room for the value of somebody who waits to send.
                    if let Some(index) = self.next_waiting(channel) {
                        let task = self.tasks.task_mut(index);
                        let Instr::Send { values, .. } = task.at.func.code[task.at.pc] else {
                            unreachable!("nobody waits to receive if there is something");
                        };
                        task.stack.send(task.at, values, channel)?;
                        task.at.pc += 1;
                        self.tasks.enqueue(index);
                    }
                } else if channel.is_closed() {
                    self.receive_nothing(*at, results, channel)?;
                } else {
                    return self.wait_for(channel, at);
                }
            }
            Instr::Close { channel } => {
                let channel = self.stack.objects[at.base.objects + channel.o()].clone();
                let channel = object(&channel).channel();
                channel.close();
                // Their instructions run again, and find that it is closed.
                while let Some(index) = self.next_waiting(channel) {
                    self.tasks.enqueue(index);
                }
            }
            Instr::Native {
                func,
                args,
                results,
            } => match func.effects() {
                [Effect::Network] => self.network(func, args, results, at)?,
                _ => self.databases(func, args, results, at)?,
            },
            _ => unreachable!("the main loop runs all others"),
        }
        Ok(())
    }

    fn open_scope(&mut self, limit: usize) {
        let tasks = Vec::new();
        self.tasks.current().scopes.push(Scope { tasks, limit });
    }

    /// Whether the current task takes requests, and some of those are not done.
    fn is_busy(&mut self) -> bool {
        let task = self.tasks.current();
        let scope = task.scopes.last();
        task.links.listens.is_some() && scope.is_some_and(|scope| !scope.tasks.is_empty())
    }

    /// Lets the others go on until somebody sends to this channel, receives from it
    /// or closes it.
    fn wait_for(&mut self, channel: &Channel, at: &mut At<'m>) -> Result<(), TrapKind> {
        let me = self.tasks.id(self.tasks.current);
        channel.add_waiting(me, |id| self.tasks.is_there(id));
        self.wait(Waits::ForChannel, at)
    }

    /// The task that has waited longest for this channel, if there is one.
    fn next_waiting(&mut self, channel: &Channel) -> Option<usize> {
        loop {
            let id = channel.next_waiting()?;
            if self.tasks.is_there(id) {
                return Some(id.index);
            }
        }
    }

    /// Writes an Option without a value.
    fn receive_nothing(
        &mut self,
        at: At<'m>,
        results: ArgsIdx,
        channel: &Channel,
    ) -> Result<(), TrapKind> {
        let results = &at.func.args[results.idx()..][..1 + channel.width().total()];
        for &reg in results {
            let ty = at.func.ty(reg).expect("verified to exist");
            let word = match ty {
                Ty::Int => 0.into(),
                Ty::Float => 0.0.into(),
                Ty::Bool => false.into(),
                Ty::Str | Ty::Collection(_) => {
                    self.stack.objects[at.base.objects + reg.o()] = match ty {
                        Ty::Collection(ty) => self.empty[ty.idx()].clone(),
                        _ => Object::Text(Text::new(String::new(), &self.meter)?).into(),
                    };
                    continue;
                }
            };
            self.stack.words[at.base.words + reg.w()] = word;
        }
        self.stack.words[at.base.words + results[0].w()] = 1.into();
        Ok(())
    }

    fn spawn(&mut self, func: &'m Function, args: ArgsIdx, at: At<'m>) -> Result<Slot, TrapKind> {
        let needed = func.regs.count();
        let used = self.tasks.registers + at.registers() + needed.total();
        if self.tasks.count >= self.limits.max_tasks || used > self.limits.max_registers {
            return Err(TrapKind::TooManyTasks);
        }
        let parent = self.tasks.current;
        self.tasks.stamps += 1;
        let stamp = self.tasks.stamps;
        // Where `add` is going to put it.
        let index = self.tasks.free.last().copied();
        let index = index.unwrap_or(self.tasks.all.len());
        let id = TaskId { index, stamp };
        let handle = Handle::new(Some(id), func.results.count(), &self.meter)?;
        let handle = Rc::new(Object::Task(Box::new(handle)));

        let count = Files {
            words: usize::from(func.params.words),
            objects: usize::from(func.params.objects),
        };
        let args = &at.func.args[args.idx()..][..count.total()];
        let (words, objects) = args.split_at(count.words);
        let mut stack = Stack {
            words: vec![Word::EMPTY; needed.words],
            objects: vec![None; needed.objects],
            callers: Vec::new(),
        };
        for (to, arg) in stack.words.iter_mut().zip(words) {
            *to = self.stack.words[at.base.words + arg.w()];
        }
        for (to, arg) in stack.objects.iter_mut().zip(objects) {
            *to = give(&mut self.stack.objects[at.base.objects + arg.o()]);
        }

        let scopes = &mut self.tasks.current().scopes;
        let scope = scopes.len() - 1;
        let place = scopes[scope].tasks.len();
        scopes[scope].tasks.push(index);
        let origin = Origin {
            parent,
            scope,
            place,
            handle: Rc::downgrade(&handle),
            func: at.func,
            pc: at.pc,
            depth: self.stack.callers.len(),
        };
        let added = self.tasks.add(Task {
            stamp,
            stack,
            at: At {
                func,
                pc: 0,
                base: Files::default(),
            },
            waits: Waits::No,
            alarm: None,
            in_line: false,
            needs: 0,
            scopes: Vec::new(),
            waiter: None,
            origin: Some(origin),
            links: Links::default(),
        });
        debug_assert_eq!(added, index);
        self.tasks.enqueue(index);
        self.share_room();
        if self.tasks.count == 1 {
            // Until now, there was no reason for the turn to end.
            self.start_turn(0);
        }
        Ok(Some(handle))
    }

    /// The current task is done, and gives these values.
    fn finish(&mut self, values: ArgsIdx, at: &mut At<'m>) -> Result<(), TrapKind> {
        let index = self.tasks.current;
        let task = self.tasks.remove(index);
        let origin = task.origin.expect("the first task ends the program");
        // Without a handle, nobody can ask for the results.
        if let Some(handle) = origin.handle.upgrade() {
            let count = at.func.results.count();
            let values = &at.func.args[values.idx()..][..count.total()];
            let (words, objects) = values.split_at(count.words);
            let words = words.iter().map(|reg| self.stack.words[reg.w()]);
            let objects = objects
                .iter()
                .map(|reg| self.stack.objects[reg.o()].clone());
            handle.handle().give(Results {
                words: words.collect(),
                objects: objects.collect(),
            });
        }
        self.stack = Stack::default();

        self.let_go(task.links);
        self.tasks.leave_scope(&origin);
        if let Some(id) = task.waiter
            && let Some(waiter) = self.tasks.find(id)
            && waiter.waits == Waits::ForTask
        {
            self.tasks.enqueue(id.index);
        }
        self.next(at)
    }

    /// Ends a task that somebody has started, unless it is over. The current one has to
    /// be set aside before that.
    pub fn end(&mut self, id: TaskId) {
        if let Some(task) = self.tasks.find(id)
            && let Some(origin) = task.origin.take()
        {
            self.tasks.leave_scope(&origin);
            self.cancel(vec![id.index]);
        }
    }

    /// Ends these tasks, and those that they started.
    fn cancel(&mut self, mut tasks: Vec<usize>) {
        while let Some(index) = tasks.pop() {
            let task = self.tasks.remove(index);
            self.tasks.calls -= task.stack.callers.len();
            self.tasks.registers -= task.at.registers();
            self.let_go(task.links);
            tasks.extend(task.scopes.into_iter().flat_map(|scope| scope.tasks));
        }
        self.share_room();
    }
}

/// Decides who is next and for how long. With a seed, both are random but the
/// same for each run with this seed. Otherwise it is first come, first served.
struct Order {
    /// Missing without a seed.
    random: Option<Random>,
    /// True if every turn is as short as it can be.
    short: bool,
}

impl Order {
    /// Half of the seeds only have short turns. Some mistakes need tasks to change
    /// places again and again, and others need one of them to get far ahead. If each
    /// run did a bit of both, the first kind would hardly ever show.
    fn new(seed: Option<u64>) -> Self {
        let mut random = seed.map(Random::new);
        let short = random.as_mut().is_some_and(|random| random.below(2) == 0);
        Order { random, short }
    }

    /// A position in a queue of this length.
    fn pick(&mut self, len: usize) -> usize {
        let random = self.random.as_mut();
        random.map_or(0, |random| random.below(len as u64) as usize)
    }

    /// Short turns are as likely as long ones, since mistakes often need one
    /// task to stop right after it started something.
    fn turn(&mut self) -> u64 {
        match self.random.as_mut().map(|random| random.below(11)) {
            Some(_) if self.short => 1,
            Some(n) => 1 << n,
            None => TURN,
        }
    }
}
