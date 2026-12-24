//! What a program sees of the network.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use crate::clock::Clock;
use crate::http::{Address, MAX_ANSWER_HEAD, MAX_HEAD, Request, Response, SendError};

/// Where a server listens, and what it accepts.
#[derive(Clone, Debug)]
pub struct Listen {
    pub host: String,
    pub port: u16,
    /// How many bytes the body of a request can have.
    pub max_body: usize,
    /// How many microseconds a request can take until all of it is there. After that, the
    /// program has as many to answer it.
    pub at_most: i64,
}

/// A request that a program sends.
#[derive(Clone, Debug)]
pub struct Outgoing {
    pub to: Address,
    pub request: Request,
    /// How many bytes the body of the answer can have.
    pub max_body: usize,
}

/// Something that happened outside of the program.
#[derive(Debug)]
pub enum Event {
    /// A server got a request. The response to it needs this id.
    Arrived {
        server: u64,
        id: u64,
        request: Request,
    },
    /// What came of a request that the program has sent.
    Answered {
        id: u64,
        result: Result<Response, SendError>,
    },
    /// Somebody wants the program to stop. This server has got its last request.
    Stopped(u64),
}

/// The network that a program can use. Whoever runs it decides what that is.
///
/// Only `wait` waits. What takes time comes as an `Event` later. Times are by
/// `Clock::elapsed`.
pub trait Network {
    /// Takes requests for a server from now on. If that is not possible, this
    /// says why.
    fn listen(&self, server: u64, at: Listen) -> Result<(), String>;

    /// Takes no more requests. Those that have no response yet get none.
    fn close(&self, server: u64);

    /// Answers a request that has arrived.
    fn respond(&self, id: u64, response: Response);

    /// Sends a request. Its id is larger than that of the one before.
    fn send(&self, id: u64, request: Outgoing, now: i64) -> Result<(), SendError>;

    /// The program no longer waits for the answer to this request. Gives true if the other
    /// side has seen nothing of it, and never will.
    fn hang_up(&self, id: u64) -> bool;

    /// The next event, if one has happened by now.
    fn poll(&self, now: i64) -> Option<Event>;

    /// Returns once there may be another event, or once the time is `until`. Gives
    /// false if neither can happen. The VM calls this when all tasks are waiting, and
    /// at least one of them for a request or an answer.
    fn wait(&self, until: Option<i64>, clock: &dyn Clock) -> bool;
}

/// Waits until the first of these times, if there is one.
fn wait_for_first(times: [Option<i64>; 2], clock: &dyn Clock) -> bool {
    let first = times.into_iter().flatten().min();
    first.map(|time| clock.wait_until(time)).is_some()
}

/// For programs that may not use the network. Has the reason.
pub struct NoNetwork(pub &'static str);

impl Network for NoNetwork {
    fn listen(&self, _: u64, _: Listen) -> Result<(), String> {
        Err(self.0.to_string())
    }

    fn close(&self, _: u64) {}

    fn respond(&self, _: u64, _: Response) {}

    fn send(&self, _: u64, _: Outgoing, _: i64) -> Result<(), SendError> {
        Err(SendError::NotSent(self.0.to_string()))
    }

    fn hang_up(&self, _: u64) -> bool {
        true
    }

    fn poll(&self, _: i64) -> Option<Event> {
        None
    }

    fn wait(&self, until: Option<i64>, clock: &dyn Clock) -> bool {
        wait_for_first([until, None], clock)
    }
}

/// How many microseconds a request is on its way in a simulated run. The clock
/// moves only when all tasks wait, so a server that starts at the same time is
/// ready by then.
const TRAVEL: i64 = 1_000;

/// A network that consists of the servers in the program itself.
#[derive(Default)]
pub struct SimulatedNetwork(RefCell<State>);

#[derive(Default)]
struct State {
    servers: BTreeMap<u64, Listen>,
    /// The requests on their way. As their ids grow, those that were sent first
    /// come first.
    travelling: BTreeMap<u64, Travelling>,
    /// The requests that have arrived and have no response yet.
    open: BTreeMap<u64, Open>,
    /// Answers that are there already.
    answers: VecDeque<(u64, Result<Response, SendError>)>,
}

struct Travelling {
    /// When it arrives.
    time: i64,
    outgoing: Outgoing,
}

struct Open {
    server: u64,
    /// True if the response must not have a body.
    only_head: bool,
}

/// Whether a host is this computer.
fn is_local(host: &str) -> bool {
    ["localhost", "127.0.0.1", "0.0.0.0", "[::1]"].contains(&host)
}

impl Listen {
    fn is_for(&self, to: &Address) -> bool {
        // A server speaks no `https` itself. But one with the name of another
        // computer stands for that one, with whatever is in front of it.
        let is_host = match is_local(&self.host) {
            true => is_local(&to.host) && !to.secure,
            false => self.host.eq_ignore_ascii_case(&to.host),
        };
        is_host && self.port == to.port
    }

    fn is_in_the_way_of(&self, other: &Listen) -> bool {
        let same = is_local(&self.host) && is_local(&other.host);
        self.port == other.port && (same || self.host.eq_ignore_ascii_case(&other.host))
    }

    /// The status for a request that the program does not get to see.
    fn refuses(&self, request: &Request) -> Option<u16> {
        if request.head_size() > MAX_HEAD {
            return Some(431);
        }
        (request.body.len() > self.max_body).then_some(413)
    }
}

impl State {
    /// A request reaches the place that it was sent to.
    fn arrive(&mut self, id: u64, travelling: Travelling) -> Event {
        let Outgoing { to, request, .. } = travelling.outgoing;
        let found = self.servers.iter().find(|(_, server)| server.is_for(&to));
        let result = match found {
            None => {
                let Address { host, port, .. } = to;
                let why = format!("nothing answers at {host}, port {port}");
                Err(SendError::NotSent(why))
            }
            Some((&server, listen)) => match listen.refuses(&request) {
                Some(status) => Ok(Response::empty(status)),
                None => {
                    let only_head = request.method == "HEAD";
                    self.open.insert(id, Open { server, only_head });
                    let mut request = request;
                    if only_head {
                        request.method = "GET".to_string();
                    }
                    return Event::Arrived {
                        server,
                        id,
                        request,
                    };
                }
            },
        };
        Event::Answered { id, result }
    }
}

impl Network for SimulatedNetwork {
    fn listen(&self, server: u64, at: Listen) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        if state
            .servers
            .values()
            .any(|known| known.is_in_the_way_of(&at))
        {
            return Err(format!("port {} is in use", at.port));
        }
        state.servers.insert(server, at);
        Ok(())
    }

    fn close(&self, server: u64) {
        let mut state = self.0.borrow_mut();
        let state = &mut *state;
        state.servers.remove(&server);
        let cut = state.open.extract_if(.., |_, open| open.server == server);
        state.answers.extend(cut.map(|(id, _)| {
            let why = "the server closed the connection".to_string();
            (id, Err(SendError::NoAnswer(why)))
        }));
    }

    fn respond(&self, id: u64, mut response: Response) {
        let mut state = self.0.borrow_mut();
        if let Some(open) = state.open.remove(&id) {
            if open.only_head {
                response.body.clear();
            }
            let result = match response.head_size() > MAX_ANSWER_HEAD {
                true => Err(SendError::head_too_large()),
                false => Ok(response),
            };
            state.answers.push_back((id, result));
        }
    }

    fn send(&self, id: u64, outgoing: Outgoing, now: i64) -> Result<(), SendError> {
        let time = now.saturating_add(TRAVEL);
        let travelling = Travelling { time, outgoing };
        self.0.borrow_mut().travelling.insert(id, travelling);
        Ok(())
    }

    fn hang_up(&self, id: u64) -> bool {
        self.0.borrow_mut().travelling.remove(&id).is_some()
    }

    fn poll(&self, now: i64) -> Option<Event> {
        let mut state = self.0.borrow_mut();
        if let Some((id, result)) = state.answers.pop_front() {
            return Some(Event::Answered { id, result });
        }
        let first = state.travelling.first_entry()?;
        if first.get().time > now {
            return None;
        }
        let (id, travelling) = first.remove_entry();
        Some(state.arrive(id, travelling))
    }

    fn wait(&self, until: Option<i64>, clock: &dyn Clock) -> bool {
        let state = self.0.borrow();
        let first = state.travelling.first_key_value();
        let next = match state.answers.is_empty() {
            true => first.map(|(_, travelling)| travelling.time),
            false => Some(i64::MIN),
        };
        wait_for_first([until, next], clock)
    }
}
