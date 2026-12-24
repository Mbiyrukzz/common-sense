//! Tasks: calls that take turns.
//!
//! Each task has registers and calls of its own. The VM works with those of one
//! task at a time, and swaps them when its turn is over. That happens when the
//! task has to wait, or when it has made a certain number of calls and backward
//! jumps. All of this is in one thread, and nothing but the [`Order`] decides
//! who is next. So a run can be repeated exactly.

use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use cns_bytecode::{ArgsIdx, Files, Function, Instr};

use crate::heap::{Handle, Object, Results, Slot, give, object};
use crate::word::Word;
use crate::{Call, Caller, Stop, TrapKind, Vm};

/// How many calls and backward jumps a turn has, if nothing else is asked for.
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

/// Why a turn is over.
pub enum Pause {
    Trap(TrapKind),
    /// The instruction needs more than what is left for this turn. It has done
    /// nothing yet.
    Spent(u64),
    /// The instruction before `pc` is about tasks. The main loop would be slower
    /// if it had to hand it over.
    Task,
    /// The first call of the task returned these values.
    Done(ArgsIdx),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Waits {
    /// It has its turn, or is in the queue for one.
    No,
    ForTask,
    /// For all tasks in its innermost scope.
    ForScope,
}

struct Task<'m> {
    stamp: u64,
    /// The next two are up to date only while another task has its turn. An
    /// instruction that has to wait runs again when the wait is over.
    stack: Stack<'m>,
    at: At<'m>,
    waits: Waits,
    /// How much the next instruction takes from the budget.
    needs: u64,
    /// The tasks that have not ended, for each open scope.
    scopes: Vec<Vec<usize>>,
    /// Who waits for this task, if somebody does.
    waiter: Option<TaskId>,
    /// Only missing for the first task.
    origin: Option<Origin<'m>>,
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
    /// Who has its turn.
    current: usize,
    /// How many tasks there are, without the first one.
    count: usize,
    stamps: u64,
    /// What all tasks except the current one have in use.
    calls: usize,
    registers: usize,
    order: Order,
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
            needs: 0,
            scopes: Vec::new(),
            waiter: None,
            origin: None,
        };
        Tasks {
            all: vec![Some(main)],
            free: Vec::new(),
            ready: VecDeque::new(),
            current: MAIN,
            count: 0,
            stamps: 0,
            calls: 0,
            registers: 0,
            order: Order(seed),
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

    /// Puts a task at the end of the queue.
    fn enqueue(&mut self, index: usize) {
        self.task_mut(index).waits = Waits::No;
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
        self.all[index].take().expect("the task has not ended")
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
        let mut at = self.tasks.task(MAIN).at;
        loop {
            let result = match self.turn(&mut at) {
                Pause::Trap(kind) => Err(kind),
                Pause::Spent(amount) => self.spent(amount, &mut at),
                Pause::Task => self.task(&mut at),
                Pause::Done(_) if self.tasks.current == MAIN => return Ok(()),
                Pause::Done(values) => self.finish(values, &mut at),
            };
            if let Err(kind) = result {
                return Err(self.stop(kind, at));
            }
        }
    }

    #[cold]
    fn stop(mut self, kind: TrapKind, at: At<'m>) -> Stop<'m> {
        if !matches!(kind, TrapKind::Stuck) {
            self.set_aside(at);
            let calls = self.tasks.trace(self.tasks.current, at.pc - 1);
            return Stop {
                kind,
                calls,
                waiting: Vec::new(),
            };
        }
        let tasks = &self.tasks;
        let trace = |index: usize| tasks.trace(index, tasks.task(index).at.pc);
        let others = (0..tasks.all.len()).filter(|&i| i != MAIN && tasks.all[i].is_some());
        Stop {
            kind,
            calls: trace(MAIN),
            waiting: others.take(SHOWN).map(trace).collect(),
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
        self.tasks.current = self.tasks.pick().ok_or(TrapKind::Stuck)?;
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
    fn wait(&mut self, waits: Waits, at: &mut At<'m>) -> Result<(), TrapKind> {
        at.pc -= 1;
        self.set_aside(*at);
        self.tasks.current().waits = waits;
        self.next(at)
    }

    /// Runs one of the instructions for tasks. Kept out of the main loop, like
    /// everything here.
    fn task(&mut self, at: &mut At<'m>) -> Result<(), TrapKind> {
        match at.func.code[at.pc - 1] {
            Instr::OpenScope {} => self.tasks.current().scopes.push(Vec::new()),
            Instr::Spawn { dst, func, args } => {
                let Some(left) = self.budget.checked_sub(1) else {
                    return self.spent(1, at);
                };
                self.budget = left;
                let handle = self.spawn(&self.funcs[func.idx()], args, *at)?;
                self.stack.objects[at.base.objects + dst.o()] = handle;
            }
            Instr::Wait { task, results } => {
                let slot = at.base.objects + task.o();
                let handle = object(&self.stack.objects[slot]).handle();
                let Some(values) = handle.take() else {
                    let me = self.tasks.id(self.tasks.current);
                    // If it was cancelled, or its results are gone, nothing
                    // ends the wait. Compiled programs never do that.
                    if let Some(task) = handle.task.and_then(|id| self.tasks.find(id)) {
                        task.waiter = Some(me);
                    }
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
                if scopes.last().is_some_and(|scope| !scope.is_empty()) {
                    return self.wait(Waits::ForScope, at);
                }
                scopes.pop();
            }
            Instr::CancelScope {} => {
                let tasks = self.tasks.current().scopes.pop();
                self.cancel(tasks.unwrap_or_default());
            }
            _ => unreachable!("the main loop runs all others"),
        }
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
        let place = scopes[scope].len();
        scopes[scope].push(index);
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
            needs: 0,
            scopes: Vec::new(),
            waiter: None,
            origin: Some(origin),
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

        let parent = self.tasks.task_mut(origin.parent);
        let innermost = origin.scope + 1 == parent.scopes.len();
        let scope = &mut parent.scopes[origin.scope];
        scope.swap_remove(origin.place);
        let is_empty = scope.is_empty();
        // The last one is now where this one was.
        let moved = scope.get(origin.place).copied();
        let joins = is_empty && innermost && parent.waits == Waits::ForScope;
        if let Some(moved) = moved
            && let Some(other) = &mut self.tasks.task_mut(moved).origin
        {
            other.place = origin.place;
        }
        if joins {
            self.tasks.enqueue(origin.parent);
        }
        if let Some(id) = task.waiter
            && let Some(waiter) = self.tasks.find(id)
            && waiter.waits == Waits::ForTask
        {
            self.tasks.enqueue(id.index);
        }
        self.next(at)
    }

    /// Ends these tasks, and those that they started.
    fn cancel(&mut self, mut tasks: Vec<usize>) {
        while let Some(index) = tasks.pop() {
            let task = self.tasks.remove(index);
            self.tasks.calls -= task.stack.callers.len();
            self.tasks.registers -= task.at.registers();
            tasks.extend(task.scopes.into_iter().flatten());
        }
        self.share_room();
    }
}

/// Decides who is next and for how long. With a seed, both are random but the
/// same for each run with this seed. Otherwise it is first come, first served.
struct Order(Option<u64>);

impl Order {
    /// A SplitMix64 generator. Also gives good numbers for seeds that are small.
    fn random(&mut self) -> Option<u64> {
        let state = self.0.as_mut()?;
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut n = *state;
        n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Some(n ^ (n >> 31))
    }

    /// A position in a queue of this length.
    fn pick(&mut self, len: usize) -> usize {
        self.random().map_or(0, |n| (n % len as u64) as usize)
    }

    /// Short turns are as likely as long ones, since mistakes often need one
    /// task to stop right after it started something.
    fn turn(&mut self) -> u64 {
        self.random().map_or(TURN, |n| 1 << (n % 11))
    }
}
