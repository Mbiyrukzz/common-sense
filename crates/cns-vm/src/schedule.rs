//! Which task has its turn, which ones wait for what, and who started whom.
//!
//! What a task consists of is up to whoever runs it: the VM has registers for each, and a native
//! program a stack. Both use this, so tasks take turns in the same order.
//!
//! A native program can also have several threads that run tasks. Then each has a current task, and says
//! which one that is before it uses this. See [`Schedule::share`].

use std::collections::{BTreeMap, VecDeque};

use crate::random::Random;
use crate::requests::Links;

/// How many calls, backward jumps and uses of channels a turn has, if nothing else
/// is asked for.
pub const TURN: u64 = 1_000;

/// The first task, which runs the entry function.
pub const MAIN: usize = 0;

/// The current task of a thread that runs none.
pub const NOBODY: usize = usize::MAX;

/// How many of the tasks that wait are shown if all of them do.
pub const SHOWN: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct TaskId {
    pub index: usize,
    /// Indexes are used again after a task has ended, but this is not.
    stamp: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    /// For a request or an answer, also from a database, for a line of the input, or for an interrupt.
    ForNetwork,
    /// For others who change the same database.
    ForDatabase,
    /// For the device that one of the tasks simulates, or as this device for what comes next.
    ForDevice,
}

/// A moment at which a task goes on, whatever it waits for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Alarm {
    /// By `Clock::elapsed`.
    time: i64,
    /// At the same time, those that were set first go first.
    number: u64,
}

struct Task<T> {
    stamp: u64,
    own: T,
    /// Whether only the first thread may run it.
    stays: bool,
    links: Links,
    waits: Waits,
    /// Set when an instruction that waits for some time first runs, and gone when
    /// it is over.
    alarm: Option<Alarm>,
    /// How much the next instruction takes from the turn.
    needs: u64,
    /// The open scopes, innermost last.
    scopes: Vec<Scope>,
    /// Who waits for this task, if somebody does.
    waiter: Option<TaskId>,
    /// Only missing for the first task.
    origin: Option<Origin>,
}

impl<T> Task<T> {
    fn new(stamp: u64, own: T, stays: bool, origin: Option<Origin>) -> Self {
        Task {
            stamp,
            own,
            stays,
            links: Links::default(),
            waits: Waits::No,
            alarm: None,
            needs: 0,
            scopes: Vec::new(),
            waiter: None,
            origin,
        }
    }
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
#[derive(Clone, Copy)]
struct Origin {
    /// The task that started it. That cannot end before this one.
    parent: usize,
    /// Which of its scopes this is in, and the position in there.
    scope: usize,
    place: usize,
}

/// Who has to know that a task has ended.
pub struct Ended {
    origin: Option<Origin>,
    waiter: Option<TaskId>,
}

/// Tasks that are to be stopped, with all that they started.
#[derive(Default)]
pub struct Stopping(Vec<usize>);

/// All tasks. `T` is what there is of each of them.
pub struct Schedule<T> {
    all: Vec<Option<Task<T>>>,
    /// The indexes in `all` that are empty.
    free: Vec<usize>,
    /// Who gets a turn. Can still name tasks that were cancelled.
    ready: VecDeque<TaskId>,
    /// The same for those that only the first thread may run, if there are several.
    staying: Option<VecDeque<TaskId>>,
    /// The same for those that the first thread must not take, as they would hold it up.
    leaving: VecDeque<TaskId>,
    /// Who gets a turn before all others, and how long that is.
    next: Option<(TaskId, u64)>,
    /// How long the turn is that was just given to somebody like that.
    fixed: Option<u64>,
    /// How often the turn went to another task than before.
    changes: u64,
    /// The alarms of all tasks that are waiting.
    alarms: BTreeMap<Alarm, usize>,
    alarm_count: u64,
    /// Who has its turn.
    current: usize,
    /// How many tasks there are, without the first one.
    count: usize,
    stamps: u64,
    order: Order,
}

impl<T> Schedule<T> {
    /// `main` is the first task. It has its turn now.
    pub fn new(main: T, seed: Option<u64>) -> Self {
        Schedule {
            all: vec![Some(Task::new(0, main, true, None))],
            free: Vec::new(),
            ready: VecDeque::new(),
            staying: None,
            leaving: VecDeque::new(),
            next: None,
            fixed: None,
            changes: 0,
            alarms: BTreeMap::new(),
            alarm_count: 0,
            current: MAIN,
            count: 0,
            stamps: 0,
            order: Order::new(seed),
        }
    }

    /// From now on, several threads run the tasks.
    pub fn share(&mut self) {
        self.staying = Some(VecDeque::new());
    }

    /// Whether only the first thread may run this task from now on.
    pub fn stay(&mut self, index: usize, stays: bool) {
        self.task_mut(index).stays = stays;
    }

    /// Which task has its turn, for a thread that has to say it later.
    pub fn current_index(&self) -> usize {
        self.current
    }

    /// This is the current task from now on, or [`NOBODY`].
    pub fn go_on_as(&mut self, index: usize) {
        self.current = index;
    }

    /// How many are in the queues: for any thread, and only for the first one. Some of them can have been cancelled.
    pub fn ready(&self) -> (usize, usize) {
        let staying = self.staying.as_ref().map_or(0, VecDeque::len);
        (self.ready.len() + self.leaving.len(), staying)
    }

    fn task(&self, index: usize) -> &Task<T> {
        self.all[index].as_ref().expect("the task has not ended")
    }

    fn task_mut(&mut self, index: usize) -> &mut Task<T> {
        self.all[index].as_mut().expect("the task has not ended")
    }

    fn current(&mut self) -> &mut Task<T> {
        self.task_mut(self.current)
    }

    pub fn id(&self, index: usize) -> TaskId {
        TaskId {
            index,
            stamp: self.task(index).stamp,
        }
    }

    /// Gives nothing if the task has ended.
    fn find(&mut self, id: TaskId) -> Option<&mut Task<T>> {
        let task = self.all[id.index].as_mut();
        task.filter(|task| task.stamp == id.stamp)
    }

    pub fn is_there(&self, id: TaskId) -> bool {
        let task = self.all[id.index].as_ref();
        task.is_some_and(|task| task.stamp == id.stamp)
    }

    /// The task that has its turn.
    pub fn me(&self) -> TaskId {
        self.id(self.current)
    }

    pub fn own(&self, index: usize) -> &T {
        &self.task(index).own
    }

    pub fn own_mut(&mut self, index: usize) -> &mut T {
        &mut self.task_mut(index).own
    }

    /// The same for the task that has its turn.
    pub fn mine(&mut self) -> &mut T {
        self.own_mut(self.current)
    }

    /// What the task that has its turn has to do with the outside.
    pub fn links(&mut self) -> &mut Links {
        &mut self.current().links
    }

    pub fn links_of(&self, index: usize) -> &Links {
        &self.task(index).links
    }

    /// How many tasks there are, without the first one.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The task that started this one.
    pub fn parent(&self, index: usize) -> Option<usize> {
        self.task(index).origin.map(|origin| origin.parent)
    }

    /// All tasks but the first one.
    pub fn others(&self) -> impl Iterator<Item = usize> {
        let others = (0..self.all.len()).filter(|&index| index != MAIN);
        others.filter(|&index| self.all[index].is_some())
    }

    /// What the task waits for, unless it has ended.
    pub fn waits(&mut self, id: TaskId) -> Option<Waits> {
        self.find(id).map(|task| task.waits)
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

    /// When the next one goes off.
    pub fn next_alarm(&self) -> Option<i64> {
        let alarm = self.alarms.first_key_value();
        alarm.map(|(alarm, _)| alarm.time)
    }

    /// Lets the current task know when this one is done.
    pub fn notify(&mut self, id: Option<TaskId>) {
        let me = self.me();
        // If it was cancelled, or somebody else has its results, it is never done.
        // Compiled programs do not wait for such a task.
        if let Some(task) = id.and_then(|id| self.find(id)) {
            task.waiter = Some(me);
        }
    }

    /// The current task does not get another turn until what it waits for has happened.
    pub fn wait(&mut self, waits: Waits) {
        let index = self.current;
        let task = self.current();
        task.waits = waits;
        if let Some(alarm) = task.alarm {
            self.alarms.insert(alarm, index);
        }
    }

    /// The current task gets another turn after all others. That has to be enough for something
    /// that `needs` this much.
    pub fn go_on_later(&mut self, needs: u64) {
        self.current().needs = needs;
        self.enqueue(self.current);
    }

    /// A task no longer waits.
    fn release(&mut self, index: usize) {
        let task = self.task_mut(index);
        task.waits = Waits::No;
        if let Some(alarm) = task.alarm {
            self.alarms.remove(&alarm);
        }
    }

    /// Gives the next turn to this task, and no matter who else is in the queue. It takes this long.
    pub fn go_next(&mut self, id: TaskId, turn: u64) {
        self.release(id.index);
        self.ready.retain(|other| *other != id);
        self.next = Some((id, turn));
    }

    /// Puts a task at the start of the queue. Without a seed, it is the next one.
    pub fn hurry(&mut self, index: usize) {
        self.release(index);
        self.ready.push_front(self.id(index));
    }

    /// Whether nobody is in the queue.
    pub fn all_wait(&self) -> bool {
        self.ready.is_empty() && self.next.is_none()
    }

    /// How often the turn went to another task than before.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// Puts a task at the end of the queue.
    pub fn enqueue(&mut self, index: usize) {
        self.put_in_queue(index, false);
    }

    /// The current task goes on after others, in any thread but the first one. If only that one may run it, it stays.
    pub fn leave_first(&mut self) {
        self.put_in_queue(self.current, true);
    }

    fn put_in_queue(&mut self, index: usize, leaves: bool) {
        self.release(index);
        let (id, stays) = (self.id(index), self.task(index).stays);
        let ready = match &mut self.staying {
            Some(staying) if stays => staying,
            Some(_) if leaves => &mut self.leaving,
            _ => &mut self.ready,
        };
        // Keeps those that were cancelled from piling up.
        if ready.len() > 2 * self.count + 16 {
            let all = &self.all;
            ready.retain(|id| {
                let task = all[id.index].as_ref();
                task.is_some_and(|task| task.stamp == id.stamp)
            });
        }
        ready.push_back(id);
    }

    /// Puts all tasks in the queue whose alarm is due.
    pub fn wake(&mut self, now: i64) {
        while let Some((alarm, &index)) = self.alarms.first_key_value()
            && alarm.time <= now
        {
            self.enqueue(index);
        }
    }

    /// Gives the turn to the next task in the queue, if there is one. The current one is in the
    /// queue as well, waits, or has ended.
    pub fn pick(&mut self) -> bool {
        if let Some((id, turn)) = self.next.take()
            && self.is_there(id)
        {
            self.fixed = Some(turn);
            self.change_to(id.index);
            return true;
        }
        let next = self.order.next(&mut self.ready, &self.all);
        next.map(|index| self.change_to(index)).is_some()
    }

    /// The same for one of several threads. The first one takes those that only it may run before all others, and the others
    /// those that it must not take.
    pub fn pick_for(&mut self, is_first: bool) -> bool {
        let own = match &mut self.staying {
            Some(staying) if is_first => staying,
            _ => &mut self.leaving,
        };
        let next = self.order.next(own, &self.all);
        let next = next.or_else(|| self.order.next(&mut self.ready, &self.all));
        next.map(|index| self.change_to(index)).is_some()
    }

    fn change_to(&mut self, index: usize) {
        self.changes += u64::from(self.current != index);
        self.current = index;
    }

    /// How long the turn is that starts now. Without other tasks it does not have to end.
    pub fn turn(&mut self) -> Option<u64> {
        let needs = std::mem::take(&mut self.current().needs);
        if let Some(turn) = self.fixed.take() {
            return Some(turn);
        }
        (self.count > 0).then(|| self.order.turn().max(needs))
    }

    /// True if there was ever another task than the first one.
    pub fn had_others(&self) -> bool {
        self.all.len() > 1
    }

    /// A task that is about to be added.
    pub fn new_id(&mut self) -> TaskId {
        self.stamps += 1;
        let index = self.free.last().copied();
        TaskId {
            index: index.unwrap_or(self.all.len()),
            stamp: self.stamps,
        }
    }

    /// Adds a task to the innermost scope of the current one. `id` is the last result of
    /// `new_id`. If there are several threads, `stays` says whether only the first one may run it.
    pub fn add(&mut self, id: TaskId, own: T, stays: bool) {
        let parent = self.current;
        let scopes = &mut self.current().scopes;
        let scope = scopes.len() - 1;
        let place = scopes[scope].tasks.len();
        scopes[scope].tasks.push(id.index);
        let origin = Origin {
            parent,
            scope,
            place,
        };
        let task = Some(Task::new(id.stamp, own, stays, Some(origin)));
        match self.free.pop() {
            Some(index) => self.all[index] = task,
            None => self.all.push(task),
        }
        self.count += 1;
        self.enqueue(id.index);
    }

    fn remove(&mut self, index: usize) -> Task<T> {
        self.count -= 1;
        self.free.push(index);
        let task = self.all[index].take().expect("the task has not ended");
        if let Some(alarm) = task.alarm {
            self.alarms.remove(&alarm);
        }
        task
    }

    pub fn open_scope(&mut self, limit: usize) {
        let tasks = Vec::new();
        self.current().scopes.push(Scope { tasks, limit });
    }

    /// Whether the innermost scope has as many tasks as it may.
    pub fn is_full(&mut self) -> bool {
        self.current().scopes.last().is_some_and(Scope::is_full)
    }

    /// Whether some tasks in the innermost scope have not ended.
    pub fn has_tasks(&mut self) -> bool {
        let scope = self.current().scopes.last();
        scope.is_some_and(|scope| !scope.tasks.is_empty())
    }

    /// Gives the tasks that are left in the innermost scope.
    pub fn close_scope(&mut self) -> Stopping {
        let scope = self.current().scopes.pop();
        Stopping(scope.map(|scope| scope.tasks).unwrap_or_default())
    }

    /// Takes a task that has ended out of its scope. The one that opened the scope may
    /// be waiting for that, to start another one or to close the scope.
    fn leave_scope(&mut self, origin: Origin) {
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

    /// The current task is done. Its links have to be let go, and then the others have to be told
    /// before the next one gets its turn.
    pub fn end(&mut self) -> (T, Links, Ended) {
        let Task {
            own,
            links,
            origin,
            waiter,
            ..
        } = self.remove(self.current);
        (own, links, Ended { origin, waiter })
    }

    pub fn tell(&mut self, ended: Ended) {
        if let Some(origin) = ended.origin {
            self.leave_scope(origin);
        }
        if let Some(id) = ended.waiter
            && self.waits(id) == Some(Waits::ForTask)
        {
            self.enqueue(id.index);
        }
    }

    /// Takes a task that somebody has started out of its scope, unless it is over.
    pub fn stop(&mut self, id: TaskId) -> Stopping {
        if let Some(task) = self.find(id)
            && let Some(origin) = task.origin.take()
        {
            self.leave_scope(origin);
            return Stopping(vec![id.index]);
        }
        Stopping::default()
    }

    /// Ends the next one of these tasks. Those that it started come after it. Its links have to be
    /// let go.
    pub fn stop_next(&mut self, stopping: &mut Stopping) -> Option<(T, Links)> {
        let task = self.remove(stopping.0.pop()?);
        let scopes = task.scopes.into_iter();
        stopping.0.extend(scopes.flat_map(|scope| scope.tasks));
        Some((task.own, task.links))
    }

    /// To be called when the first task is over.
    pub fn check_nothing_left(&self) {
        assert_eq!(self.count, 0, "some tasks have not ended");
        assert!(self.alarms.is_empty(), "some alarms are left");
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

    /// Takes the next one out of a queue, unless all of them were cancelled.
    fn next<T>(&mut self, ready: &mut VecDeque<TaskId>, all: &[Option<Task<T>>]) -> Option<usize> {
        while !ready.is_empty() {
            let random = self.random.as_mut();
            let place = random.map_or(0, |random| random.below(ready.len() as u64) as usize);
            let id = match place {
                0 => ready.pop_front(),
                _ => ready.swap_remove_back(place),
            }?;
            let task = all[id.index].as_ref();
            if task.is_some_and(|task| task.stamp == id.stamp) {
                return Some(id.index);
            }
        }
        None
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
