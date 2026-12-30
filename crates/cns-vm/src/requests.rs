//! What tasks have to do with the network and databases: the servers of a program, the requests
//! that they get, those that the program sends, and calls to databases that take a while. The lines
//! that somebody types are also here.
//!
//! The VM and native programs both use this, as they do with [`Schedule`]. So what happens to a
//! request, and when, is the same in both. Only they know how to make objects of it.
//!
//! A task waits for the network as for a channel: it tries again once there is something for it.
//! What arrives counts as memory of the program from then on.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use crate::databases::{Asked, Databases, Done, Kept, Refused};
use crate::devices::Lines;
use crate::http::{Headers, Request, Response, SendError, path};
use crate::network::{Event, Listen, Network, Outgoing};
use crate::schedule::{Schedule, TaskId, Waits};
use crate::text::MakeText;
use crate::{Input, NoLine, TrapKind, calendar, devices};

type Result<T> = std::result::Result<T, TrapKind>;

/// Where the memory of a program is counted.
pub trait Memory {
    /// Memory that is in use as long as this is there.
    type Charge;

    /// Fails if there is not enough left.
    fn hold(&self, bytes: usize) -> Result<Self::Charge>;
}

/// What a task has to do with the outside. All of it ends with the task.
#[derive(Clone, Copy, Default)]
pub struct Links {
    /// The server for which it takes requests.
    pub listens: Option<u64>,
    /// The last request that it took, to answer it.
    pub answers: Option<u64>,
    /// The request that it has sent, while it waits for the answer.
    sends: Option<u64>,
    /// The same for a call to a database that takes a while.
    asks: Option<u64>,
    /// Whether it waits, or has waited, for others who change a database.
    in_line: bool,
    /// Its place among those that wait for a line of the input.
    reads: Option<u64>,
    /// The same for an interrupt.
    line: Option<u64>,
    /// Whether it simulates the device, see [`Devices`](crate::devices::Devices).
    pub simulates: bool,
}

/// Everything that is going on. `C` is what `Memory` gives.
pub struct Requests<C> {
    servers: BTreeMap<u64, Server>,
    /// The requests that have no response yet.
    arrived: BTreeMap<u64, Arrived<C>>,
    /// When the time is up for each of these.
    deadlines: BTreeSet<(i64, u64)>,
    sent: BTreeMap<u64, Sent<C>>,
    /// The calls to databases that take a while.
    asked: BTreeMap<u64, Asked<C>>,
    /// Those that wait for a line of the input. The first one gets the next line.
    readers: BTreeMap<u64, TaskId>,
    /// Those that wait for an interrupt, and the number of the line. The first one for a line gets the next one.
    interrupted: BTreeMap<u64, (u32, TaskId)>,
    /// How many of all of these there have been.
    count: u64,
    /// Those that wait for others who change a database, in the order in which they came. Can
    /// still name tasks that do something else now.
    line: Vec<TaskId>,
    /// How many transactions were over when these last had a turn.
    seen_over: u64,
}

impl<C> Default for Requests<C> {
    fn default() -> Self {
        Requests {
            servers: BTreeMap::new(),
            arrived: BTreeMap::new(),
            deadlines: BTreeSet::new(),
            sent: BTreeMap::new(),
            asked: BTreeMap::new(),
            readers: BTreeMap::new(),
            interrupted: BTreeMap::new(),
            count: 0,
            line: Vec::new(),
            seen_over: 0,
        }
    }
}

struct Server {
    /// Who takes its requests.
    task: TaskId,
    /// Those that nobody has taken yet. The first may have been answered in the meantime, as
    /// they had to wait for too long.
    queue: VecDeque<u64>,
    /// How many microseconds a request can take.
    at_most: i64,
    /// True if there will be no more of them.
    has_stopped: bool,
}

struct Arrived<C> {
    server: u64,
    /// The method and the path, for a report about an error.
    about: String,
    _charge: C,
    /// Until a task takes it.
    request: Option<(Request, C)>,
    deadline: i64,
    /// Who answers it.
    task: Option<TaskId>,
    /// Whether one of those that work for it has failed. If several threads run them, others can fail before it is given up.
    has_failed: bool,
}

struct Sent<C> {
    task: TaskId,
    /// For what is on its way.
    _charge: C,
    answer: Option<Result<(Answer, C)>>,
}

type Answer = std::result::Result<Response, SendError>;

/// What a program gives to start a server.
pub struct NewServer<'a> {
    pub host: &'a str,
    pub port: i64,
    /// How many bytes a body can have.
    pub max_body: i64,
    /// The same for any String of the program.
    pub max_text: usize,
    /// How many microseconds an answer can take.
    pub at_most: i64,
}

/// What comes next in a call to a database.
pub enum Step {
    /// The task has to wait for this, and tries again after that.
    Wait(Waits),
    /// The call has to be started.
    Start(Try),
    /// This came of it.
    Done(Try, std::result::Result<Done, Refused>),
}

/// How it is with the line when a task tries to make a call to a database.
#[derive(Clone, Copy)]
pub struct Try {
    now: i64,
    in_line: bool,
    /// Whether it has waited for long enough.
    is_late: bool,
}

/// How long a call waits for the others who change the same database, in microseconds.
const IN_LINE: i64 = 10_000_000;

/// How many bytes a program needs for this many Strings, besides what is in them. In a List, they
/// can take up twice as much as they need.
fn strings(count: usize) -> usize {
    use crate::heap::{OBJECT, SLOT};
    count * (OBJECT + 2 * SLOT)
}

/// About how much memory a program needs for a request or an answer with these texts and this body.
pub fn size<'a>(texts: impl Iterator<Item = &'a str>, body: &[u8]) -> usize {
    let sizes = texts.map(|text| strings(1) + text.len());
    sizes.fold(strings(2) + body.len(), usize::saturating_add)
}

fn texts(headers: &Headers) -> impl Iterator<Item = &str> {
    headers.iter().flat_map(|(name, value)| [&**name, value])
}

/// What a program gets of an answer: whether there is one, its status, and which kind of error there
/// is. Then come the headers, the body, and the reason.
pub fn answer_parts(answer: Answer) -> ([i64; 3], Headers, Vec<u8>, String) {
    match answer {
        Ok(response) => {
            let words = [0, response.status.into(), 0];
            (words, response.headers, response.body, String::new())
        }
        Err(error) => {
            let (variant, why) = error.parts();
            let words = [1, 0, variant];
            (words, Headers::new(), Vec::new(), why.to_string())
        }
    }
}

impl<C> Requests<C> {
    pub fn is_idle(&self) -> bool {
        self.servers.is_empty()
            && self.arrived.is_empty()
            && self.sent.is_empty()
            && self.asked.is_empty()
            && self.readers.is_empty()
            && self.interrupted.is_empty()
    }

    /// Whether somebody waits for an interrupt.
    pub fn need_lines(&self) -> bool {
        !self.interrupted.is_empty()
    }

    /// Whether there is a server that could get some.
    pub fn are_expected(&self) -> bool {
        self.servers.values().any(|server| !server.has_stopped)
    }

    /// Whether something could happen in the network, a database or the input that a task waits for.
    pub fn need_network(&self) -> bool {
        self.are_expected()
            || !self.sent.is_empty()
            || !self.asked.is_empty()
            || !self.readers.is_empty()
    }

    /// Whether whoever waits for the next line of the input can try again. This can be so after somebody else has taken one,
    /// or was stopped.
    pub fn can_read(&self, input: &dyn Input) -> bool {
        !self.readers.is_empty() && input.has_news()
    }

    /// When the time is up for the next request.
    pub fn deadline(&self) -> Option<i64> {
        self.deadlines.first().map(|&(time, _)| time)
    }

    fn number(&mut self) -> u64 {
        self.count += 1;
        self.count
    }

    /// Answers a request, unless that has already happened. Gives the task that was
    /// about to do so.
    pub fn respond(
        &mut self,
        id: u64,
        response: Response,
        network: &dyn Network,
    ) -> Option<TaskId> {
        let arrived = self.arrived.remove(&id)?;
        self.deadlines.remove(&(arrived.deadline, id));
        network.respond(id, response);
        arrived.task
    }

    /// Forgets a server and its requests.
    fn close(&mut self, server: u64, network: &dyn Network) {
        self.servers.remove(&server);
        network.close(server);
        self.arrived.retain(|_, arrived| arrived.server != server);
        let arrived = &self.arrived;
        self.deadlines.retain(|(_, id)| arrived.contains_key(id));
    }

    /// Waits no longer for the answer to a request. Gives true if the other side has
    /// seen nothing of it.
    fn hang_up(&mut self, id: u64, network: &dyn Network) -> bool {
        self.sent.remove(&id);
        network.hang_up(id)
    }

    // Programs only have numbers for servers and requests. Those that the compiler makes use
    // them correctly. For others, any number has to do no harm.

    /// Takes requests for the current task from now on. Gives a number for the server.
    pub fn listen<T>(
        &mut self,
        at: NewServer,
        schedule: &mut Schedule<T>,
        network: &dyn Network,
    ) -> (u64, std::result::Result<(), String>) {
        // After `serve` has returned, the task can do so again.
        if let Some(last) = schedule.links().listens
            && let Some(server) = self.servers.get(&last)
            && server.has_stopped
        {
            self.close(last, network);
            schedule.links().listens = None;
        }
        let number = self.number();
        let port = at.port;
        let result = match u16::try_from(port).ok().filter(|&port| port > 0) {
            None => Err(format!("there is no port {port}")),
            Some(_) if schedule.links().listens.is_some() => {
                Err("this task has a server already".to_string())
            }
            Some(port) => {
                // A program could not make a longer String either.
                let max_body = usize::try_from(at.max_body.max(0));
                let listen = Listen {
                    host: at.host.to_string(),
                    port,
                    max_body: max_body.unwrap_or(usize::MAX).min(at.max_text),
                    at_most: at.at_most,
                };
                network.listen(number, listen)
            }
        };
        if result.is_ok() {
            schedule.links().listens = Some(number);
            let server = Server {
                task: schedule.me(),
                queue: VecDeque::new(),
                at_most: at.at_most,
                has_stopped: false,
            };
            self.servers.insert(number, server);
        }
        (number, result)
    }

    /// The number of the next request to a server, or nothing if there will be none. Fails if
    /// the current task has to wait for it.
    pub fn next(&mut self, server: u64, me: TaskId) -> std::result::Result<Option<u64>, Waits> {
        let Some(server) = self.servers.get_mut(&server) else {
            return Ok(None);
        };
        server.task = me;
        match server.queue.pop_front() {
            None if !server.has_stopped => Err(Waits::ForNetwork),
            next => Ok(next),
        }
    }

    /// The current task gets a request, to answer it. Gives nothing if somebody else has it, or if
    /// it is too late.
    pub fn take<T>(&mut self, id: u64, schedule: &mut Schedule<T>) -> Option<Request> {
        let arrived = self.arrived.get_mut(&id)?;
        // From now on, the objects of the program count.
        let (request, _) = arrived.request.take()?;
        arrived.task = Some(schedule.me());
        schedule.links().answers = Some(id);
        Some(request)
    }

    /// Sends a request for the current task, and gives what came of it. `make` puts it together, and
    /// takes the memory for it before that. Gives nothing if the task has to wait for the network,
    /// and then try again.
    pub fn exchange<T>(
        &mut self,
        at_most: i64,
        now: i64,
        max_body: usize,
        make: impl FnOnce() -> Result<(Request, C)>,
        schedule: &mut Schedule<T>,
        network: &dyn Network,
    ) -> Result<Option<Answer>> {
        let known = match schedule.links().sends {
            Some(id) => {
                let sent = self.sent.get_mut(&id);
                sent.and_then(|sent| sent.answer.take())
            }
            None => {
                let (mut request, charge) = make()?;
                let address = match at_most > 0 {
                    true => request.prepare(),
                    false => Err("there was no time to send it".to_string()),
                };
                let address = address.map_err(SendError::NotSent);
                let id = self.number();
                let outgoing = address.map(|to| Outgoing {
                    to,
                    request,
                    max_body,
                });
                match outgoing.and_then(|outgoing| network.send(id, outgoing, now)) {
                    Ok(()) => {
                        schedule.links().sends = Some(id);
                        let sent = Sent {
                            task: schedule.me(),
                            _charge: charge,
                            answer: None,
                        };
                        self.sent.insert(id, sent);
                        None
                    }
                    Err(error) => Some(Ok((Err(error), charge))),
                }
            }
        };
        if known.is_none() && !schedule.time_is_up(at_most, now) {
            return Ok(None);
        }
        schedule.forget_alarm();
        let id = schedule.links().sends.take();
        let is_unseen = id.is_some_and(|id| self.hang_up(id, network));
        let Some(known) = known else {
            let time = calendar::duration_text(at_most);
            let error = match is_unseen {
                true => SendError::NotSent(format!("it could not be sent within {time}")),
                false => SendError::NoAnswer(format!("there was no answer within {time}")),
            };
            return Ok(Some(Err(error)));
        };
        known.map(|(answer, _)| Some(answer))
    }

    /// The next line for the current task, or nothing if there will be no more. Fails if it has to
    /// wait for that. `make` says how long the line can be.
    pub fn line<T>(
        &mut self,
        make: &impl MakeText,
        schedule: &mut Schedule<T>,
        input: &dyn Input,
    ) -> std::result::Result<Result<Option<String>>, Waits> {
        let mine = schedule.links().reads;
        let first = self.readers.keys().next().copied();
        let (longest, left) = (make.longest(), make.left());
        let found = match first == mine {
            true => input.line(longest.min(left)),
            false => Err(NoLine::Later),
        };
        let line = match found {
            Ok(line) => Ok(line),
            Err(NoLine::TooLong) if left < longest => Err(TrapKind::OutOfMemory),
            Err(NoLine::TooLong) => Err(TrapKind::StringTooLong),
            Err(NoLine::Later) => {
                if mine.is_none() {
                    let number = self.number();
                    self.readers.insert(number, schedule.me());
                    schedule.links().reads = Some(number);
                }
                return Err(Waits::ForNetwork);
            }
        };
        if let Some(mine) = schedule.links().reads.take() {
            self.readers.remove(&mine);
        }
        Ok(line)
    }

    /// The current task waits for an interrupt from this line. Fails if there was none yet.
    pub fn wait_for_line<T>(
        &mut self,
        line: i64,
        schedule: &mut Schedule<T>,
        lines: &dyn Lines,
    ) -> std::result::Result<Result<()>, Waits> {
        let Some(line) = devices::known_line(line) else {
            return Ok(Err(TrapKind::NoSuchLine { line }));
        };
        let mine = schedule.links().line;
        let first = self.first_for(line);
        let mut is_there = first == mine && lines.take(line);
        if first == mine && !is_there {
            lines.open(line);
            is_there = lines.take(line);
        }
        if !is_there {
            if mine.is_none() {
                let number = self.number();
                self.interrupted.insert(number, (line, schedule.me()));
                schedule.links().line = Some(number);
            }
            return Err(Waits::ForNetwork);
        }
        if let Some(mine) = schedule.links().line.take() {
            self.interrupted.remove(&mine);
        }
        // The next one waits already, and does not ask again before there is something.
        if self.first_for(line).is_some() {
            lines.open(line);
        }
        Ok(Ok(()))
    }

    /// Who gets the next interrupt from this line, by its place.
    fn first_for(&self, line: u32) -> Option<u64> {
        let mut waiting = self.interrupted.iter();
        let first = waiting.find(|(_, (other, _))| *other == line);
        first.map(|(&number, _)| number)
    }

    /// Lets those go on for which there was an interrupt. They do so before all others, as a device can have little
    /// room for what comes next.
    pub fn take_interrupts<T>(&mut self, schedule: &mut Schedule<T>, lines: &dyn Lines) {
        let mut seen = 0;
        for &(line, task) in self.interrupted.values() {
            let is_first = seen & 1 << line == 0;
            seen |= 1 << line;
            if is_first && lines.has(line) && schedule.waits(task) == Some(Waits::ForNetwork) {
                schedule.hurry(task.index);
            }
        }
    }

    /// The current task wants something from a database. This says whether it can, or what it has
    /// to wait for.
    pub fn before_call<T>(
        &mut self,
        now: i64,
        schedule: &mut Schedule<T>,
        databases: &dyn Databases,
    ) -> Step {
        // Whoever comes back from the line has already taken this time.
        let Links { asks, in_line, .. } = *schedule.links();
        let delay = databases.delay();
        if asks.is_none() && !in_line && delay > 0 && !schedule.time_is_up(delay, now) {
            return Step::Wait(Waits::ForTime);
        }
        let is_late = in_line && schedule.time_is_up(IN_LINE, now);
        let tried = Try {
            now,
            in_line,
            is_late,
        };
        let Some(id) = asks else {
            return Step::Start(tried);
        };
        let asked = self.asked.get_mut(&id);
        if let Some(kept) = asked.and_then(|asked| asked.answer.take()) {
            self.asked.remove(&id);
            return Step::Done(tried, kept.take());
        }
        if is_late && databases.give_up(id) {
            self.asked.remove(&id);
            return Step::Done(tried, Err(Refused::Busy));
        }
        // It has started, so it is no longer the others that take the time.
        if is_late {
            leave_line(schedule);
        }
        Step::Wait(Waits::ForNetwork)
    }

    /// Looks at what came of a call. Either that is what the program gets, or the task has to wait
    /// for this, and then try again.
    pub fn after_call<T>(
        &mut self,
        tried: Try,
        result: std::result::Result<Done, Refused>,
        schedule: &mut Schedule<T>,
    ) -> std::result::Result<std::result::Result<Done, Refused>, Waits> {
        let task = schedule.me();
        schedule.links().asks = None;
        let waits = match result {
            Err(Refused::Busy) if !tried.is_late => {
                self.line.push(task);
                Waits::ForDatabase
            }
            Err(Refused::Later(id)) => {
                self.asked.insert(id, Asked { task, answer: None });
                schedule.links().asks = Some(id);
                Waits::ForNetwork
            }
            result => {
                leave_line(schedule);
                return Ok(result);
            }
        };
        schedule.links().in_line = true;
        if !tried.in_line {
            // Sets the alarm.
            schedule.time_is_up(IN_LINE, tried.now);
        }
        Err(waits)
    }

    /// Lets those in line try again if a transaction is over since they last did. They keep
    /// their order.
    pub fn call_next<T>(&mut self, schedule: &mut Schedule<T>, databases: &dyn Databases) {
        let over = databases.count_over();
        if self.line.is_empty() || std::mem::replace(&mut self.seen_over, over) == over {
            return;
        }
        for id in std::mem::take(&mut self.line) {
            if schedule.waits(id) == Some(Waits::ForDatabase) {
                schedule.enqueue(id.index);
            }
        }
    }

    /// Answers those requests whose time is up. If a task still works for one of them, this gives
    /// it, and has to be called again once that task has been stopped.
    pub fn give_up_late(&mut self, now: i64, network: &dyn Network) -> Option<TaskId> {
        while let Some(&(time, id)) = self.deadlines.first()
            && time <= now
        {
            let task = self.respond(id, Response::empty(503), network);
            if task.is_some() {
                return task;
            }
        }
        None
    }

    /// Deals with what has happened outside.
    pub fn take_events<T, M: Memory<Charge = C>>(
        &mut self,
        now: i64,
        schedule: &mut Schedule<T>,
        network: &dyn Network,
        databases: &Rc<dyn Databases>,
        input: &dyn Input,
        memory: &M,
    ) {
        while let Some(event) = network.poll(now) {
            match event {
                Event::Arrived {
                    server,
                    id,
                    request,
                } => {
                    // Without memory for it, there is not much else to do.
                    let arrived = self.arrive(server, id, request, now, memory);
                    match arrived {
                        Ok(Some(task)) => tell(task, schedule),
                        Ok(None) => {}
                        Err(_) => network.respond(id, Response::empty(503)),
                    }
                }
                Event::Answered { id, result } => {
                    if let Some(sent) = self.sent.get_mut(&id) {
                        let charge = memory.hold(result.as_ref().map_or(0, Response::size));
                        sent.answer = Some(charge.map(|charge| (result, charge)));
                        tell(sent.task, schedule);
                    }
                }
                Event::Stopped(server) => {
                    if let Some(server) = self.servers.get_mut(&server) {
                        server.has_stopped = true;
                        tell(server.task, schedule);
                    }
                }
                Event::Elsewhere => {}
            }
        }
        while let Some((id, result)) = databases.poll() {
            let kept = Kept::new(result, memory, databases);
            if let Some(asked) = self.asked.get_mut(&id) {
                asked.answer = Some(kept);
                tell(asked.task, schedule);
            }
        }
        // This can also be the turn of one that somebody else was before.
        if let Some(&task) = self.readers.values().next()
            && input.has_news()
        {
            tell(task, schedule);
        }
    }

    /// Gives the task that takes the requests of this server.
    fn arrive(
        &mut self,
        number: u64,
        id: u64,
        request: Request,
        now: i64,
        memory: &impl Memory<Charge = C>,
    ) -> Result<Option<TaskId>> {
        let Some(server) = self.servers.get_mut(&number) else {
            return Ok(None);
        };
        // What comes after the path can contain passwords.
        let about = format!("{} {}", request.method, path(&request.url));
        let deadline = now.saturating_add(server.at_most);
        let arrived = Arrived {
            server: number,
            _charge: memory.hold(strings(1) + about.len())?,
            about,
            deadline,
            task: None,
            has_failed: false,
            request: {
                let charge = memory.hold(request.size())?;
                Some((request, charge))
            },
        };
        server.queue.push_back(id);
        self.arrived.insert(id, arrived);
        self.deadlines.insert((deadline, id));
        Ok(Some(server.task))
    }

    /// The task that took a request for which the current one works, if there is one, and which
    /// request that is.
    pub fn answering<T>(&self, schedule: &Schedule<T>) -> Option<(TaskId, u64)> {
        let mut index = schedule.me().index;
        loop {
            if let Some(request) = schedule.links_of(index).answers {
                return Some((schedule.id(index), request));
            }
            index = schedule.parent(index)?;
        }
    }

    /// The method and path of the request for which the current task works, if there
    /// is one that has no response yet.
    pub fn request<T>(&self, schedule: &Schedule<T>) -> Option<&str> {
        let (_, id) = self.answering(schedule)?;
        Some(&self.arrived.get(&id)?.about)
    }

    /// The current task has failed. Gives false if the request for which it works has already failed, or is gone.
    pub fn fails_first<T>(&mut self, schedule: &Schedule<T>) -> bool {
        let request = self.answering(schedule).map(|(_, id)| id);
        let arrived = request.and_then(|id| self.arrived.get_mut(&id));
        arrived.is_some_and(|arrived| !std::mem::replace(&mut arrived.has_failed, true))
    }

    /// To be called when a task is gone.
    pub fn let_go(&mut self, links: Links, network: &dyn Network, databases: &dyn Databases) {
        if let Some(id) = links.sends {
            self.hang_up(id, network);
        }
        if let Some(id) = links.asks {
            let asked = self.asked.remove(&id);
            if asked.is_some_and(|asked| asked.answer.is_none()) {
                databases.forget(id);
            }
        }
        if let Some(reader) = links.reads {
            self.readers.remove(&reader);
        }
        if let Some(line) = links.line {
            self.interrupted.remove(&line);
        }
        if let Some(server) = links.listens {
            self.close(server, network);
        }
        // Compiled programs always give a response before the task is over.
        if let Some(id) = links.answers {
            self.respond(id, Response::empty(500), network);
        }
    }
}

/// Something has arrived for a task, which may be waiting for it.
fn tell<T>(id: TaskId, schedule: &mut Schedule<T>) {
    if schedule.waits(id) == Some(Waits::ForNetwork) {
        schedule.enqueue(id.index);
    }
}

/// The current task has got its turn with a database, or gives up.
fn leave_line<T>(schedule: &mut Schedule<T>) {
    schedule.links().in_line = false;
    schedule.forget_alarm();
}

impl Request {
    /// About how much memory a program needs for it.
    fn size(&self) -> usize {
        size(
            texts(&self.headers).chain([&*self.method, &self.url]),
            &self.body,
        )
    }
}

impl Response {
    fn size(&self) -> usize {
        size(texts(&self.headers), &self.body)
    }
}
