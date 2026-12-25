//! How tasks use the network: the servers of a program, the requests that they
//! get, and those that the program sends. Calls to databases that take a while are here as well.
//!
//! A task waits for the network as for a channel: its instruction runs again once
//! there is something for it. What arrives counts as memory of the program from then
//! on.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Files, Native};

use crate::databases::{Asked, Kept};
use crate::heap::{Charge, List, Meter, OBJECT, Object, Slot, Text, object};
use crate::http::{Headers, Request, Response, SendError, path};
use crate::native::{Registers, Room};
use crate::network::{Event, Listen, Network, Outgoing};
use crate::schedule::{TaskId, Waits};
use crate::tasks::At;
use crate::text::MakeText;
use crate::{TrapKind, Vm, calendar};

type Result<T> = std::result::Result<T, TrapKind>;

/// What a task has to do with the network. All of it ends with the task.
#[derive(Clone, Copy, Default)]
pub struct Links {
    /// The server for which it takes requests.
    pub listens: Option<u64>,
    /// The last request that it took, to answer it.
    pub answers: Option<u64>,
    /// The request that it has sent, while it waits for the answer.
    pub sends: Option<u64>,
    /// The same for a call to a database that takes a while.
    pub asks: Option<u64>,
}

/// Everything that is going on.
#[derive(Default)]
pub struct Requests {
    servers: BTreeMap<u64, Server>,
    /// The requests that have no response yet.
    arrived: BTreeMap<u64, Arrived>,
    /// When the time is up for each of these.
    deadlines: BTreeSet<(i64, u64)>,
    sent: BTreeMap<u64, Sent>,
    /// The calls to databases that take a while.
    pub asked: BTreeMap<u64, Asked>,
    /// How many servers and sent requests there have been.
    count: u64,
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

struct Arrived {
    server: u64,
    method: Slot,
    url: Slot,
    /// The headers and the body, until a task takes them.
    rest: Option<[Slot; 2]>,
    deadline: i64,
    /// Who answers it.
    task: Option<TaskId>,
}

struct Sent {
    task: TaskId,
    /// For what is on its way.
    _charge: Charge,
    answer: Option<Result<Answer>>,
}

/// What `Native::Exchange` gives.
struct Answer {
    words: [i64; 3],
    objects: [Slot; 3],
}

impl Requests {
    pub fn is_idle(&self) -> bool {
        self.servers.is_empty()
            && self.arrived.is_empty()
            && self.sent.is_empty()
            && self.asked.is_empty()
    }

    /// Whether there is a server that could get some.
    pub fn are_expected(&self) -> bool {
        self.servers.values().any(|server| !server.has_stopped)
    }

    /// Whether something could happen in the network or a database that a task waits for.
    pub fn need_network(&self) -> bool {
        self.are_expected() || !self.sent.is_empty() || !self.asked.is_empty()
    }

    /// What came of a call to a database, if that is known.
    pub fn take_answer(&mut self, id: u64) -> Option<Kept> {
        let answer = self.asked.get_mut(&id)?.answer.take()?;
        self.asked.remove(&id);
        Some(answer)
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
    fn respond(&mut self, id: u64, response: Response, network: &dyn Network) -> Option<TaskId> {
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
}

/// About how much memory it takes to copy these headers.
fn size(headers: &Slot) -> usize {
    let texts = object(headers).objects().iter();
    let sizes = texts.map(|text| size_of::<String>() + object(text).str().len());
    sizes.fold(OBJECT, usize::saturating_add)
}

fn headers(slot: &Slot) -> Headers {
    let (pairs, _) = object(slot).objects().as_chunks();
    let text = |slot| object(slot).str().to_string();
    let pairs = pairs.iter();
    pairs
        .map(|[name, value]| (text(name), text(value)))
        .collect()
}

/// Text from outside, which belongs to the program from now on.
fn text(text: String, meter: &Rc<Meter>) -> Result<Slot> {
    Ok(Object::Text(Text::new(text, meter)?).into())
}

fn pairs(headers: Headers, meter: &Rc<Meter>) -> Result<Slot> {
    let width = Files {
        words: 0,
        objects: 2,
    };
    let mut list = List::new(width, meter)?;
    for (name, value) in headers {
        list.push_objects([text(name, meter)?, text(value, meter)?])?;
    }
    Ok(Object::List(list).into())
}

impl Answer {
    fn new(result: std::result::Result<Response, SendError>, meter: &Rc<Meter>) -> Result<Answer> {
        let (response, why, words) = match result {
            Ok(response) => {
                let status = response.status.into();
                (response, "", [0, status, 0])
            }
            Err(ref error) => {
                let (variant, why) = error.parts();
                (Response::empty(0), why, [1, 0, variant])
            }
        };
        let objects = [
            pairs(response.headers, meter)?,
            text(response.body, meter)?,
            text(why.to_string(), meter)?,
        ];
        Ok(Answer { words, objects })
    }
}

impl<'m> Vm<'m, '_> {
    /// Runs one of the native functions that use the network.
    pub fn network(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        let network = self.host.network;
        let now = self.host.clock.elapsed();
        let room = Room::new(&self.meter, self.limits, &self.host);
        let (words, objects) = self.stack.window(*at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        let (tasks, requests) = (&mut self.tasks, &mut self.requests);
        let me = tasks.me();
        // Programs only have numbers for servers and requests. Those that the compiler
        // makes use them correctly. For others, any number has to do no harm.
        match func {
            Native::Listen => {
                // After `serve` has returned, the task can do so again.
                if let Some(last) = tasks.links().listens
                    && requests
                        .servers
                        .get(&last)
                        .is_some_and(|last| last.has_stopped)
                {
                    requests.close(last, network);
                    tasks.links().listens = None;
                }
                let server = requests.number();
                let port = regs.int(0);
                let known = u16::try_from(port).ok().filter(|&port| port > 0);
                let result = match known {
                    None => Err(format!("there is no port {port}")),
                    Some(_) if tasks.links().listens.is_some() => {
                        Err("this task has a server already".to_string())
                    }
                    Some(port) => {
                        // A program could not make a longer String either.
                        let max_body = usize::try_from(regs.int(1).max(0));
                        let max_body = max_body.unwrap_or(usize::MAX);
                        let at = Listen {
                            host: regs.str(3).to_string(),
                            port,
                            max_body: max_body.min(self.limits.max_string),
                            at_most: regs.int(2),
                        };
                        network.listen(server, at)
                    }
                };
                if result.is_ok() {
                    tasks.links().listens = Some(server);
                    let server_of_task = Server {
                        task: me,
                        queue: VecDeque::new(),
                        at_most: regs.int(2),
                        has_stopped: false,
                    };
                    requests.servers.insert(server, server_of_task);
                }
                let failed = i64::from(result.is_err());
                let why = room.copy(&result.err().unwrap_or_default())?;
                regs.give_all([failed, server as i64], [why]);
            }
            Native::NextRequest => {
                let server = requests.servers.get_mut(&(regs.int(0) as u64));
                let next = server.and_then(|server| {
                    server.task = me;
                    let next = server.queue.pop_front();
                    (next.is_some() || !server.has_stopped).then_some(next)
                });
                if let Some(None) = next {
                    return self.wait(Waits::ForNetwork, at);
                }
                return regs.give_option(next.flatten().map(|id| [id as i64]), 0);
            }
            Native::TakeRequest => {
                let id = regs.int(0) as u64;
                let arrived = requests.arrived.get_mut(&id);
                let taken = arrived.and_then(|arrived| {
                    let [headers, body] = arrived.rest.take()?;
                    arrived.task = Some(me);
                    Some([arrived.method.clone(), arrived.url.clone(), headers, body])
                });
                if taken.is_some() {
                    tasks.links().answers = Some(id);
                }
                let missing = i64::from(taken.is_none());
                let parts = match taken {
                    Some(parts) => parts,
                    None => {
                        let nothing = room.copy("")?;
                        let headers = pairs(Headers::new(), room.meter)?;
                        [nothing.clone(), nothing.clone(), headers, nothing]
                    }
                };
                regs.give_all([missing], parts);
            }
            Native::GiveResponse => {
                let id = regs.int(0) as u64;
                let body = regs.str(3);
                let size = size(regs.slot(2)).saturating_add(body.len());
                let _charge = Charge::new(size, room.meter)?;
                let headers = headers(regs.slot(2));
                let response = Response::new(regs.int(1), headers, body.to_string());
                let response = response.map_err(TrapKind::NotHttp)?;
                requests.respond(id, response, network);
                self.take_events(now);
            }
            Native::Exchange => {
                let at_most = regs.int(0);
                let sends = tasks.links().sends;
                let answer = match sends {
                    Some(id) => requests
                        .sent
                        .get_mut(&id)
                        .and_then(|sent| sent.answer.take()),
                    None => {
                        let [method, url, body] = [1, 2, 4].map(|i| regs.str(i));
                        let texts = method.len() + url.len() + body.len();
                        let size = size(regs.slot(3)).saturating_add(texts);
                        let charge = Charge::new(size, room.meter)?;
                        let mut request = Request {
                            method: method.to_string(),
                            url: url.to_string(),
                            headers: headers(regs.slot(3)),
                            body: body.to_string(),
                        };
                        let address = match at_most > 0 {
                            true => request.prepare(),
                            false => Err("there was no time to send it".to_string()),
                        };
                        let address = address.map_err(SendError::NotSent);
                        let id = requests.number();
                        let outgoing = address.map(|to| Outgoing {
                            to,
                            request,
                            max_body: self.limits.max_string,
                        });
                        match outgoing.and_then(|outgoing| network.send(id, outgoing, now)) {
                            Ok(()) => {
                                tasks.links().sends = Some(id);
                                let sent = Sent {
                                    task: me,
                                    _charge: charge,
                                    answer: None,
                                };
                                requests.sent.insert(id, sent);
                                None
                            }
                            Err(error) => Some(Answer::new(Err(error), room.meter)),
                        }
                    }
                };
                if answer.is_none() && !tasks.time_is_up(at_most, now) {
                    return self.wait(Waits::ForNetwork, at);
                }
                tasks.forget_alarm();
                let id = tasks.links().sends.take();
                let is_unseen = id.is_some_and(|id| requests.hang_up(id, network));
                let answer = answer.unwrap_or_else(|| {
                    let time = calendar::duration_text(at_most);
                    let error = match is_unseen {
                        true => SendError::NotSent(format!("it could not be sent within {time}")),
                        false => SendError::NoAnswer(format!("there was no answer within {time}")),
                    };
                    Answer::new(Err(error), room.meter)
                });
                let Answer { words, objects } = answer?;
                regs.give_all(words, objects);
            }
            _ => unreachable!("only for functions that use the network"),
        }
        Ok(())
    }

    /// Deals with what has happened in the network, and with requests whose time is
    /// up. The current task has been set aside, or has ended.
    pub fn look_outside(&mut self, now: i64) {
        while let Some(&(time, id)) = self.requests.deadlines.first()
            && time <= now
        {
            let response = Response::empty(503);
            if let Some(task) = self.requests.respond(id, response, self.host.network) {
                self.end(task);
            }
        }
        self.take_events(now);
    }

    fn take_events(&mut self, now: i64) {
        while let Some(event) = self.host.network.poll(now) {
            match event {
                Event::Arrived {
                    server,
                    id,
                    request,
                } => {
                    // Without memory for it, there is not much else to do.
                    if self.arrive(server, id, request, now).is_err() {
                        self.host.network.respond(id, Response::empty(503));
                    }
                }
                Event::Answered { id, result } => {
                    if let Some(sent) = self.requests.sent.get_mut(&id) {
                        sent.answer = Some(Answer::new(result, &self.meter));
                        self.tasks.arrived(sent.task);
                    }
                }
                Event::Stopped(server) => {
                    if let Some(server) = self.requests.servers.get_mut(&server) {
                        server.has_stopped = true;
                        self.tasks.arrived(server.task);
                    }
                }
                Event::Elsewhere => {}
            }
        }
        let databases = &self.host.databases;
        while let Some((id, result)) = databases.poll() {
            let kept = Kept::new(result, &self.meter, databases);
            if let Some(asked) = self.requests.asked.get_mut(&id) {
                asked.answer = Some(kept);
                self.tasks.arrived(asked.task);
            }
        }
    }

    fn arrive(&mut self, number: u64, id: u64, request: Request, now: i64) -> Result<()> {
        let Some(server) = self.requests.servers.get_mut(&number) else {
            return Ok(());
        };
        let deadline = now.saturating_add(server.at_most);
        let arrived = Arrived {
            server: number,
            method: text(request.method, &self.meter)?,
            url: text(request.url, &self.meter)?,
            rest: Some([
                pairs(request.headers, &self.meter)?,
                text(request.body, &self.meter)?,
            ]),
            deadline,
            task: None,
        };
        server.queue.push_back(id);
        self.tasks.arrived(server.task);
        self.requests.arrived.insert(id, arrived);
        self.requests.deadlines.insert((deadline, id));
        Ok(())
    }

    /// The method and path of the request for which the current task works, if there
    /// is one that has no response yet.
    pub fn request(&self) -> Option<String> {
        let (_, id) = self.tasks.answering()?;
        let arrived = self.requests.arrived.get(&id)?;
        // What comes after the path can contain passwords.
        let path = path(object(&arrived.url).str());
        Some(format!("{} {path}", object(&arrived.method).str()))
    }

    /// Ends a request because of an error, and everything that was done for it. The
    /// current task has been set aside.
    pub fn give_up(&mut self, task: TaskId, id: u64) {
        let response = Response::empty(500);
        self.requests.respond(id, response, self.host.network);
        self.end(task);
    }

    /// To be called when a task is gone.
    pub fn let_go(&mut self, links: Links) {
        let (requests, network) = (&mut self.requests, self.host.network);
        if let Some(id) = links.sends {
            requests.hang_up(id, network);
        }
        if let Some(id) = links.asks {
            let asked = requests.asked.remove(&id);
            if asked.is_some_and(|asked| asked.answer.is_none()) {
                self.host.databases.forget(id);
            }
        }
        if let Some(server) = links.listens {
            requests.close(server, network);
        }
        // Compiled programs always give a response before the task is over.
        if let Some(id) = links.answers {
            requests.respond(id, Response::empty(500), network);
        }
    }
}
