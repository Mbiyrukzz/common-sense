//! Interrupts and ports. In the VM, there is no real device, so a task of the program answers for one, see `simulate`
//! in `std/bare.cns`. It gets its turn when somebody uses a port, and at random moments to send an interrupt.

use std::cell::Cell;

use crate::TrapKind;
use crate::random::Random;
use crate::requests::Links;
use crate::schedule::{Schedule, TaskId, Waits};

/// The number of a line, if it is one from which an interrupt can come. The timer has the first one, and the third one
/// is where the second half of them comes in.
pub fn known_line(line: i64) -> Option<u32> {
    let line = u32::try_from(line).ok()?;
    ((1..16).contains(&line) && line != 2).then_some(line)
}

/// Where interrupts come from. A line that has sent one is quiet until somebody asks for the next one, and then
/// sends what came in between.
pub trait Lines {
    /// The line can send one from now on, or what it has kept.
    fn open(&self, line: u32);

    /// Whether there was an interrupt that nobody has taken yet, which counts as taken from then on.
    fn take(&self, line: u32) -> bool;

    /// The same, but it stays there.
    fn has(&self, line: u32) -> bool;
}

/// Lines with nothing at the other end, unless the program itself sends something. Each number has a bit for each line.
#[derive(Default)]
pub struct SimulatedLines {
    /// Those that can send something.
    open: Cell<u32>,
    /// Those that have sent something that nobody has taken yet.
    noted: Cell<u32>,
    /// Those that have something to send, but were quiet at that time.
    kept: Cell<u32>,
}

impl SimulatedLines {
    fn raise(&self, line: u32) {
        let bit = 1 << line;
        if self.open.get() & bit == 0 {
            // Two of them are the same as one.
            self.kept.set(self.kept.get() | bit);
            return;
        }
        self.open.set(self.open.get() & !bit);
        self.noted.set(self.noted.get() | bit);
    }
}

impl Lines for SimulatedLines {
    fn open(&self, line: u32) {
        let bit = 1 << line;
        if self.has(line) {
            return;
        }
        self.open.set(self.open.get() | bit);
        if self.kept.get() & bit != 0 {
            self.kept.set(self.kept.get() & !bit);
            self.raise(line);
        }
    }

    fn take(&self, line: u32) -> bool {
        let is_there = self.has(line);
        self.noted.set(self.noted.get() & !(1 << line));
        is_there
    }

    fn has(&self, line: u32) -> bool {
        self.noted.get() & 1 << line != 0
    }
}

/// What somebody does with a port.
#[derive(Clone, Copy)]
pub enum Access {
    Read { port: i64 },
    Write { port: i64, value: i64 },
}

impl Access {
    /// What `next_access` gives for it.
    fn parts(self) -> [i64; 3] {
        match self {
            Access::Read { port } => [1, port, 0],
            Access::Write { port, value } => [2, port, value],
        }
    }
}

/// An access that somebody waits for.
struct Asked {
    task: TaskId,
    /// What was left of its turn. It ends after that, as if nobody had been there in between.
    left: u64,
    state: State,
}

enum State {
    /// The device does not know yet.
    New(Access),
    Known,
    Answered(i64),
}

/// How many moments can pass in which only the device has a turn and nothing happens. If nobody else waits for a certain
/// time, it is over then: the program would wait forever.
const QUIET: u64 = 1_000;

/// Without a seed, how many microseconds a moment takes.
const MOMENT: i64 = 1_000;

/// How many times a port can be used in one, at most.
const PATIENCE: u64 = 16;

pub const NO_DEVICE: &str =
    "In the VM, the program itself has to be the device, see `simulate` in `std/bare`";
pub const QUIET_DEVICE: &str =
    "The simulated device had 1000 moments to send an interrupt, and there was none";

/// The simulated device, and who uses it.
pub struct Devices {
    pub lines: SimulatedLines,
    /// The task that answers for it.
    device: Option<TaskId>,
    asked: Option<Asked>,
    /// Those that wait until the others are done.
    in_line: Vec<TaskId>,
    /// Missing without a seed.
    random: Option<Random>,
    /// Whether the device has done everything, and waits for the next moment or access.
    waits: bool,
    /// When the next moment is, if that is decided.
    next_moment: Option<i64>,
    /// How many times others can use a port until then. So it comes even if somebody asks again and again, without
    /// waiting.
    patience: u64,
    /// How many moments were quiet, and how often the turn had gone to another task by then.
    quiet: u64,
    last_change: u64,
}

impl Devices {
    pub fn new(seed: Option<u64>) -> Self {
        Devices {
            lines: SimulatedLines::default(),
            device: None,
            asked: None,
            in_line: Vec::new(),
            // Its numbers have nothing to do with those that choose who has a turn.
            random: seed.map(|seed| Random::new(!seed)),
            waits: false,
            next_moment: None,
            patience: 0,
            quiet: 0,
            last_change: 0,
        }
    }

    pub fn raise(&self, line: i64) -> Result<(), TrapKind> {
        let known = known_line(line).ok_or(TrapKind::NoSuchLine { line })?;
        self.lines.raise(known);
        Ok(())
    }

    /// What to say if all tasks wait forever, and that has to do with a device.
    pub fn note(&self, is_needed: bool) -> Option<&'static str> {
        match self.device {
            Some(_) => Some(QUIET_DEVICE),
            None => (is_needed || !self.in_line.is_empty()).then_some(NO_DEVICE),
        }
    }

    /// To be called when a task is gone.
    pub fn let_go<T>(&mut self, links: Links, schedule: &mut Schedule<T>) {
        if links.simulates {
            self.device = None;
            self.waits = false;
            if let Some(asked) = self.asked.take() {
                // The next device gets that.
                self.in_line.insert(0, asked.task);
            }
            self.go_on(schedule);
        }
    }

    /// Lets the next one in line try again.
    fn go_on<T>(&mut self, schedule: &mut Schedule<T>) {
        while !self.in_line.is_empty() {
            let task = self.in_line.remove(0);
            if schedule.waits(task) == Some(Waits::ForDevice) {
                schedule.enqueue(task.index);
                return;
            }
        }
    }

    /// The current task uses a port. Gives the answer, or nothing if it has to wait for that. `left` is what its turn
    /// still has.
    pub fn access<T>(
        &mut self,
        access: Access,
        left: u64,
        schedule: &mut Schedule<T>,
    ) -> Option<i64> {
        let task = schedule.me();
        if let Some(asked) = &self.asked {
            // Whoever has asked gets the next turn after the answer. So only that task, or the device, can be here.
            if let State::Answered(answer) = asked.state
                && asked.task == task
            {
                self.asked = None;
                self.go_on(schedule);
                return Some(answer);
            }
            self.in_line.push(task);
            return None;
        }
        let Some(device) = self.device.filter(|&device| device != task) else {
            self.in_line.push(task);
            return None;
        };
        self.asked = Some(Asked {
            task,
            left,
            state: State::New(access),
        });
        // Otherwise it is in the middle of something, and looks for this afterwards.
        if self.waits {
            schedule.go_next(device, u64::MAX);
        }
        None
    }

    /// Makes the current task the device. Gives false if there is another one.
    pub fn enter<T>(&mut self, schedule: &mut Schedule<T>) -> bool {
        let task = schedule.me();
        if self.device.is_none() {
            self.device = Some(task);
            schedule.links().simulates = true;
            self.go_on(schedule);
        }
        self.device == Some(task)
    }

    /// The device has done what was asked, and this is what came of it. That only counts for the first call after it.
    pub fn answer<T>(&mut self, answer: i64, schedule: &mut Schedule<T>) {
        let Some(asked) = &mut self.asked else {
            return;
        };
        if !matches!(asked.state, State::Known) {
            return;
        }
        self.patience = self.patience.saturating_sub(1);
        if schedule.is_there(asked.task) {
            asked.state = State::Answered(answer);
            schedule.go_next(asked.task, asked.left);
        } else {
            // It was stopped, and the others still wait.
            self.asked = None;
            self.go_on(schedule);
        }
    }

    /// What the device has to do next, if there is something: the kind, the port and the number.
    pub fn next<T>(&mut self, schedule: &mut Schedule<T>) -> Option<[i64; 3]> {
        let asked = self.asked.as_mut()?;
        let State::New(access) = asked.state else {
            return None;
        };
        asked.state = State::Known;
        self.waits = false;
        schedule.forget_alarm();
        Some(access.parts())
    }
}

/// What the device does if nobody has asked it for anything.
pub enum Moment {
    /// The next moment is there.
    Now,
    /// It goes on after the others.
    AfterOthers,
    /// It waits for its alarm, if it has one, or until somebody uses a port.
    Later,
}

impl Devices {
    /// `is_alone` is true if nobody outside of the program can wake a task.
    pub fn moment<T>(&mut self, now: i64, is_alone: bool, schedule: &mut Schedule<T>) -> Moment {
        let at = match self.next_moment {
            Some(at) => at,
            None => self.choose(now, is_alone, schedule),
        };
        schedule.forget_alarm();
        if self.patience == 0 || self.waits && at <= now {
            self.waits = false;
            self.next_moment = None;
            let changes = schedule.changes();
            self.quiet = match changes == self.last_change {
                true => self.quiet + 1,
                false => 0,
            };
            self.last_change = changes;
            return Moment::Now;
        }
        self.waits = true;
        if at <= now {
            return Moment::AfterOthers;
        }
        if at < i64::MAX {
            // Only sets the alarm.
            schedule.time_is_up(at - now, now);
        }
        Moment::Later
    }

    /// Decides when the next moment is. Half of them come right after whoever is in the queue, as if the interrupt came
    /// in the middle of what they do.
    fn choose<T>(&mut self, now: i64, is_alone: bool, schedule: &Schedule<T>) -> i64 {
        let (delay, patience) = match &mut self.random {
            None => (MOMENT, PATIENCE),
            Some(random) => {
                let delay = match random.below(2) {
                    0 => 0,
                    _ => 1 << random.below(15),
                };
                (delay, 1 + random.below(PATIENCE))
            }
        };
        self.patience = patience;
        let at = match self.quiet >= QUIET && is_alone && schedule.all_wait() {
            // Nothing happens before that.
            true => schedule.next_alarm().unwrap_or(i64::MAX),
            false => now.saturating_add(delay),
        };
        self.next_moment = Some(at);
        at
    }
}
