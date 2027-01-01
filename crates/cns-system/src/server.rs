//! The connections of all servers, in threads of their own.
//!
//! They read whole requests, hand them to the program, and write the responses. So a calculation that takes long does not keep
//! the network waiting, nor the other way round. The system tells them which connections have something to read or room to
//! write, so one thread can look after many of them. If a program runs on several cores, there are several, as one could not
//! read as many requests as such a program can answer.
//!
//! The first thread accepts all connections, and hands each to the thread that has the fewest. There it stays. Only the first
//! one learns that somebody wants the program to stop, and tells the others.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cns_vm::{Event, Response};
use mio::net::{TcpListener, TcpStream};
use mio::{Events, Interest, Poll, Token};

use crate::events::ToProgram;
use crate::http1::{self, GO_ON, Message, Reader, Step};
use crate::network::{Caller, ORDERS, Orders, note_shortage};
use crate::signals::{self, Signals};

/// What a thread has to do, for the program or for another thread.
pub enum Order {
    Listen {
        server: u64,
        /// Only the first thread gets it. It was registered with `listener_token`.
        listener: Option<TcpListener>,
        max_body: usize,
        /// How long it can take until all of a request is there.
        at_most: Duration,
        /// How many threads can still have requests for it.
        left: Arc<AtomicUsize>,
    },
    /// Ends the connections of a server, except where a response is on its way.
    Close(u64),
    Respond(u64, Response),
    /// Does the same as `Close` for all servers, and ends the thread once all responses
    /// are out.
    Finish,
    /// Looks after another connection of a server.
    Take(TcpStream, u64),
    /// Ends a connection if it is still idle and has this deadline, and tells the first thread.
    MakeRoom(Idle),
    /// There may be room for another connection now.
    HasRoom,
    /// Somebody wants the program to stop.
    Stop,
    /// The same for the first thread, if this does not come by a token.
    Signal(signals::Number),
}

/// When an idle connection has taken too long, and its token.
type Idle = (Instant, usize);

/// What the threads of a program have in common.
pub struct Together {
    pub callers: Vec<Caller<Order>>,
    limits: Limits,
    parts: Vec<Part>,
    /// How many bytes of requests and responses all connections have.
    bytes: AtomicUsize,
    /// How many threads do not know yet that somebody wants the program to stop.
    unaware: AtomicUsize,
}

/// What the others may know of a thread.
#[derive(Default)]
struct Part {
    /// How many connections it has, or will have.
    connections: AtomicUsize,
    /// Its idle ones. So the first is the one that was not used for the longest time.
    idle: Mutex<BTreeSet<Idle>>,
}

impl Together {
    pub fn new(callers: Vec<Caller<Order>>, limits: Limits) -> Self {
        Together {
            limits,
            parts: callers.iter().map(|_| Part::default()).collect(),
            bytes: AtomicUsize::new(0),
            unaware: AtomicUsize::new(callers.len()),
            callers,
        }
    }

    /// How many each thread has.
    pub fn connections(&self) -> impl Iterator<Item = usize> {
        let parts = self.parts.iter();
        parts.map(|part| part.connections.load(Ordering::Relaxed))
    }

    fn idle(&self, thread: usize) -> MutexGuard<'_, BTreeSet<Idle>> {
        let idle = self.parts[thread].idle.lock();
        idle.unwrap_or_else(PoisonError::into_inner)
    }

    /// The thread whose connection was not used for the longest time, unless that is safe.
    fn longest_idle(&self, now: Instant) -> Option<(Idle, usize)> {
        let firsts = (0..self.parts.len()).filter_map(|thread| {
            let first = self.idle(thread).first().copied();
            Some((first?, thread))
        });
        let latest = now + IDLE_TIME - SAFE_TIME;
        firsts
            .min()
            .filter(|((deadline, _), _)| *deadline <= latest)
    }

    fn has_too_much(&self) -> bool {
        self.bytes.load(Ordering::Acquire) > self.limits.bytes
    }

    /// Changes how many bytes count for a connection.
    fn count(&self, before: usize, after: usize) {
        let Some(less) = before.checked_sub(after) else {
            self.bytes.fetch_add(after - before, Ordering::AcqRel);
            return;
        };
        let all = self.bytes.fetch_sub(less, Ordering::AcqRel);
        if all > self.limits.bytes && all - less <= self.limits.bytes {
            // Each of them can have connections that wait for this.
            self.callers.iter().for_each(Caller::call);
        }
    }
}

/// Which of so many threads has the connection that waits for the response to this request.
pub fn thread_of(request: u64, threads: usize) -> usize {
    (request % threads as u64) as usize
}

const SIGNALS: usize = ORDERS.0 + 1;
const FIRST_CONNECTION: usize = SIGNALS + Signals::COUNT;

pub fn listener_token(server: u64) -> Token {
    // Connections count from the other end.
    Token(usize::MAX - server as usize)
}

/// What all threads together may have.
#[derive(Clone, Copy)]
pub struct Limits {
    /// How many connections there can be, if the system allows that many.
    pub connections: usize,
    /// How many bytes of requests and responses there can be. Above that, no other request is read, so there can be about as
    /// much as one of them for each thread more.
    pub bytes: usize,
    /// How many connections a thread gets before the next one gets any. With few, one thread is faster than several, as it
    /// does more each time that it wakes.
    pub few: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            connections: 10_000,
            bytes: 256 << 20,
            few: 64,
        }
    }
}

/// How long a client can take for everything before the body.
const HEAD_TIME: Duration = Duration::from_secs(10);

/// How long a connection stays open without being used, or without the client taking
/// anything of a response.
const IDLE_TIME: Duration = Duration::from_secs(60);

/// How long an idle connection is safe if there are too many. What it is for may still be
/// on its way.
const SAFE_TIME: Duration = Duration::from_secs(1);

/// How long a client that was refused can take to end the connection. If there was still
/// something to read, it could lose the response otherwise.
const LINGER_TIME: Duration = Duration::from_secs(2);

/// How long clients have to finish what they send or receive when the program stops.
const STOP_TIME: Duration = Duration::from_secs(5);

/// When to try again if there is no room for another connection.
const RETRY_TIME: Duration = Duration::from_millis(50);

/// How many bytes to read or write at once.
const PIECE: usize = 16 << 10;

/// How many times one connection can do so before it is the turn of the others.
const TURN: usize = 32;

/// How many connections to accept before it is the turn of those that are there.
const ACCEPTED: usize = 256;

pub struct Thread {
    poll: Poll,
    orders: Orders<Order>,
    /// Only the first one has them.
    signals: Option<Signals>,
    connections: HashMap<usize, Connection>,
    /// How many there have been.
    count: usize,
    shared: Shared,
    /// Set if there is no room for another connection until then.
    retry: Option<Instant>,
    /// True once somebody wants the program to stop.
    is_stopping: bool,
    /// True once the program has ended.
    is_finishing: bool,
}

/// What a connection needs to know of the others.
struct Shared {
    /// Which thread this is.
    number: usize,
    together: Arc<Together>,
    servers: BTreeMap<u64, Server>,
    events: ToProgram,
    /// The time when this round started.
    now: Instant,
    /// How many requests there have been.
    count: u64,
    /// Which connection waits for the response to a request.
    answering: HashMap<u64, usize>,
    /// When connections have taken too long, except for idle ones.
    deadlines: BTreeSet<(Instant, usize)>,
    /// The connections that wait until all threads have fewer bytes.
    held: Vec<usize>,
    /// The connections that could go on at once.
    ready: Vec<usize>,
    buffer: Box<[u8]>,
}

struct Server {
    state: Takes,
    max_body: usize,
    at_most: Duration,
    left: Arc<AtomicUsize>,
}

/// Which requests a server takes.
enum Takes {
    /// If `has_more` is true, there may be connections to accept. The system only says
    /// so once. Only the first thread has the listener.
    All {
        listener: Option<TcpListener>,
        has_more: bool,
    },
    /// Only those that have begun to arrive.
    Begun,
    /// None, and the others know that.
    None,
}

struct Connection {
    token: usize,
    server: u64,
    stream: TcpStream,
    /// False once the system has said that it has nothing to read or no room to write. It
    /// says when that changes, but only once.
    is_readable: bool,
    is_writable: bool,
    state: State,
    /// When this state has taken too long.
    deadline: Option<Instant>,
    /// When the request began to arrive.
    begin: Instant,
    reader: Reader,
    /// What goes out, and how much of that is gone.
    out: Vec<u8>,
    written: usize,
    /// How many bytes of its request or response count.
    bytes: usize,
    /// True if it cannot go on because all connections have too many.
    is_held: bool,
    /// True if there will be no other request.
    is_last: bool,
    /// True if the last request was not read to its end.
    was_refused: bool,
    /// True if the response must not have a body.
    only_head: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Nothing of the next request has arrived.
    Idle,
    /// Some of what comes before its body has.
    Head,
    Body,
    /// The program has the request.
    Answering(u64),
    Writing,
    /// The last response is out. What still arrives does not matter.
    Closing,
}

/// What a connection can do next.
enum Next {
    /// Something, at once.
    Work,
    /// Nothing, until something happens.
    Wait,
    /// It is over.
    End,
}

impl Thread {
    pub fn new(
        number: usize,
        poll: Poll,
        orders: Orders<Order>,
        together: Arc<Together>,
        events: ToProgram,
    ) -> io::Result<Thread> {
        let signals = match number {
            0 => {
                let caller = together.callers[0].clone();
                let tell = move |signal| caller.order(Order::Signal(signal));
                Some(Signals::new(poll.registry(), SIGNALS, tell)?)
            }
            _ => None,
        };
        Ok(Thread {
            poll,
            orders,
            signals,
            connections: HashMap::new(),
            count: 0,
            shared: Shared {
                number,
                together,
                servers: BTreeMap::new(),
                events,
                now: Instant::now(),
                count: 0,
                answering: HashMap::new(),
                deadlines: BTreeSet::new(),
                held: Vec::new(),
                ready: Vec::new(),
                buffer: vec![0; PIECE].into(),
            },
            retry: None,
            is_stopping: false,
            is_finishing: false,
        })
    }

    pub fn run(mut self) {
        let mut events = Events::with_capacity(1024);
        while !(self.is_finishing && self.connections.is_empty()) {
            let time = self.time_to_wait();
            match self.poll.poll(&mut events, time) {
                Err(error) if error.kind() != ErrorKind::Interrupted => {
                    panic!("cannot wait for the network: {error}")
                }
                _ => self.shared.now = Instant::now(),
            }
            for event in &events {
                let token = event.token();
                if let Some(connection) = self.connections.get_mut(&token.0) {
                    connection.is_readable |= event.is_readable() || event.is_read_closed();
                    connection.is_writable |= event.is_writable() || event.is_write_closed();
                    self.shared.ready.push(token.0);
                } else if let Some(signals) = &mut self.signals
                    && let Some(signal) = signals.arrived(token)
                {
                    self.signal(signal);
                } else {
                    self.shared.look_at_listener(token);
                }
            }
            self.follow_orders();
            for token in std::mem::take(&mut self.shared.ready) {
                self.work(token);
            }
            // After those that have ended have made room.
            self.accept();
            self.end_late();
            self.release();
            if self.is_stopping {
                self.report_stopped();
            }
        }
    }

    /// How long nothing has to be done, unless something happens. No limit if this
    /// gives nothing.
    fn time_to_wait(&self) -> Option<Duration> {
        let shared = &self.shared;
        let is_busy = !shared.ready.is_empty() || (self.retry.is_none() && shared.has_more());
        if is_busy {
            return Some(Duration::ZERO);
        }
        let deadline = shared.first_deadline().map(|(time, _)| time);
        let first = deadline.into_iter().chain(self.retry).min()?;
        Some(first.saturating_duration_since(Instant::now()))
    }

    fn follow_orders(&mut self) {
        self.orders.hear();
        while let Some(order) = self.orders.next() {
            match order {
                Order::Listen {
                    server,
                    listener,
                    max_body,
                    at_most,
                    left,
                } => {
                    let has_more = listener.is_some();
                    let state = match self.is_stopping {
                        false => Takes::All { listener, has_more },
                        true => Takes::Begun,
                    };
                    let new = Server {
                        state,
                        max_body,
                        at_most,
                        left,
                    };
                    self.shared.servers.insert(server, new);
                }
                Order::Close(server) => {
                    self.shared.servers.remove(&server);
                    self.close(|connection| connection.server == server);
                }
                Order::Respond(id, response) => {
                    // The connection can be gone.
                    if let Some(token) = self.shared.answering.remove(&id)
                        && let Some(connection) = self.connections.get_mut(&token)
                    {
                        connection.respond(response, &mut self.shared);
                        self.shared.ready.push(token);
                    }
                }
                Order::Finish => {
                    self.is_finishing = true;
                    self.shared.servers.clear();
                    self.close(|_| true);
                    self.hurry();
                }
                Order::Take(stream, server) => self.take(stream, server),
                Order::MakeRoom((deadline, token)) => {
                    // It can have got something to do meanwhile.
                    let connection = self.connections.get(&token);
                    if connection.is_some_and(|connection| {
                        connection.state == State::Idle && connection.deadline == Some(deadline)
                    }) {
                        self.remove(token);
                    }
                    self.shared.together.callers[0].order(Order::HasRoom);
                }
                Order::HasRoom => self.retry = None,
                Order::Stop => self.stop(),
                Order::Signal(signal) => self.signal(signal),
            }
        }
    }

    /// Ends those of these connections that have no response yet.
    fn close(&mut self, which: impl Fn(&Connection) -> bool) {
        let all = self.connections.values();
        let ended = all.filter(|connection| {
            let is_out = matches!(connection.state, State::Writing | State::Closing);
            which(connection) && !is_out
        });
        for token in ended.map(|connection| connection.token).collect::<Vec<_>>() {
            self.remove(token);
        }
    }

    /// Lets no connection take longer than `STOP_TIME` from now on.
    fn hurry(&mut self) {
        let last = self.shared.now + STOP_TIME;
        for connection in self.connections.values_mut() {
            if connection.deadline.is_some_and(|deadline| deadline > last) {
                connection.turn(connection.state, Some(last), &mut self.shared);
            }
        }
    }

    fn signal(&mut self, signal: signals::Number) {
        // The program may have begun to listen just now.
        self.follow_orders();
        let mut servers = self.shared.servers.values();
        if !servers.any(|server| matches!(server.state, Takes::All { .. })) {
            // Nobody waits for it, or somebody is tired of waiting.
            signals::end_program(signal);
            return;
        }
        // Who has sent a request before now gets an answer. It may not have been seen yet.
        self.retry = None;
        self.accept();
        let together = Arc::clone(&self.shared.together);
        for caller in &together.callers[1..] {
            caller.order(Order::Stop);
        }
        self.stop();
    }

    /// Takes only the requests that have begun to arrive from now on.
    fn stop(&mut self) {
        self.is_stopping = true;
        for server in self.shared.servers.values_mut() {
            server.state = Takes::Begun;
        }
        for token in self.connections.keys().copied().collect::<Vec<_>>() {
            if let Some(connection) = self.connections.get_mut(&token) {
                connection.is_readable = true;
            }
            self.work(token);
        }
        self.hurry();
        let together = &self.shared.together;
        let is_last = together.unaware.fetch_sub(1, Ordering::AcqRel) == 1;
        if is_last && together.connections().any(|count| count > 0) {
            crate::say("Finishing the last requests. Ctrl-C again ends the program at once");
        }
    }

    /// Tells the program which servers have got their last request.
    fn report_stopped(&mut self) {
        let shared = &mut self.shared;
        for (&number, server) in &mut shared.servers {
            let is_reading = |connection: &Connection| {
                let state = connection.state;
                matches!(state, State::Idle | State::Head | State::Body)
            };
            let mut all = self.connections.values();
            if matches!(server.state, Takes::Begun)
                && !all.any(|connection| connection.server == number && is_reading(connection))
            {
                server.state = Takes::None;
                // The program has got the requests of the others before that.
                if server.left.fetch_sub(1, Ordering::AcqRel) == 1 {
                    shared.events.tell(Event::Stopped(number));
                }
            }
        }
    }

    fn accept(&mut self) {
        if self.retry.is_some_and(|time| time > self.shared.now) {
            return;
        }
        self.retry = None;
        let mut left = ACCEPTED;
        for number in self.shared.servers.keys().copied().collect::<Vec<_>>() {
            // Whether anybody is still waiting is not known after the first one.
            let mut is_first = true;
            while left > 0
                && let Some(server) = self.shared.servers.get_mut(&number)
                && let Takes::All {
                    listener: Some(listener),
                    has_more,
                } = &mut server.state
                && *has_more
            {
                left -= 1;
                // Whoever has done nothing for the longest time goes if there are too many.
                let (together, now) = (&self.shared.together, self.shared.now);
                let is_full = together.connections().sum::<usize>() >= together.limits.connections;
                let idle = is_full.then(|| together.longest_idle(now)).flatten();
                let accepted = match is_full && idle.is_none() {
                    true => Err(ErrorKind::QuotaExceeded.into()),
                    false => listener.accept().inspect_err(note_shortage),
                };
                let error = match accepted {
                    Ok((stream, _)) => {
                        is_first = false;
                        if let Some(idle) = idle {
                            self.make_room(idle);
                        }
                        self.add(stream, number);
                        continue;
                    }
                    Err(error) => error,
                };
                // Except for the first kinds, the system most likely does not allow so many.
                match error.kind() {
                    ErrorKind::WouldBlock => *has_more = false,
                    ErrorKind::Interrupted | ErrorKind::ConnectionAborted => {}
                    _ if !is_first => {
                        // It says that even if nobody waits. If somebody does, there is
                        // another event now.
                        let (token, wanted) = (listener_token(number), Interest::READABLE);
                        let asked = self.poll.registry().reregister(listener, token, wanted);
                        *has_more = asked.is_err();
                        break;
                    }
                    _ => {
                        let idle = together.longest_idle(now);
                        if !idle.is_some_and(|idle| self.make_room(idle)) {
                            self.retry = Some(self.shared.now + RETRY_TIME);
                            return;
                        }
                    }
                }
            }
        }
    }

    /// Ends an idle connection. Gives false if another thread has to do that, which says when it is done.
    fn make_room(&mut self, (idle, thread): (Idle, usize)) -> bool {
        if thread == self.shared.number {
            self.remove(idle.1);
            return true;
        }
        let together = &self.shared.together;
        // The next time, it is the turn of another one.
        together.idle(thread).remove(&idle);
        together.callers[thread].order(Order::MakeRoom(idle));
        false
    }

    /// Finds a thread for a new connection.
    fn add(&mut self, stream: TcpStream, server: u64) {
        let together = &self.shared.together;
        let fewest = together.connections().enumerate();
        let fewest = fewest.min_by_key(|&(_, count)| (count + 1).max(together.limits.few));
        let thread = fewest.map_or(self.shared.number, |(thread, _)| thread);
        let connections = &together.parts[thread].connections;
        connections.fetch_add(1, Ordering::Relaxed);
        match thread == self.shared.number {
            true => self.take(stream, server),
            false => together.callers[thread].order(Order::Take(stream, server)),
        }
    }

    /// Has one connection less than others think.
    fn lose(&self) {
        let shared = &self.shared;
        let connections = &shared.together.parts[shared.number].connections;
        connections.fetch_sub(1, Ordering::Relaxed);
    }

    fn take(&mut self, mut stream: TcpStream, server: u64) {
        // It can have been closed meanwhile.
        let Some(max_body) = self
            .shared
            .servers
            .get(&server)
            .map(|server| server.max_body)
        else {
            return self.lose();
        };
        let token = FIRST_CONNECTION + self.count;
        self.count += 1;
        // Otherwise the end of a long response could wait until the client has confirmed
        // the rest. Without this, it only takes longer.
        let _ = stream.set_nodelay(true);
        let wanted = Interest::READABLE | Interest::WRITABLE;
        let registry = self.poll.registry();
        if registry
            .register(&mut stream, Token(token), wanted)
            .is_err()
        {
            return self.lose();
        }
        let mut connection = Connection {
            token,
            server,
            stream,
            is_readable: false,
            is_writable: true,
            state: State::Idle,
            deadline: None,
            begin: self.shared.now,
            reader: Reader::new(max_body),
            out: Vec::new(),
            written: 0,
            bytes: 0,
            is_held: false,
            is_last: false,
            was_refused: false,
            only_head: false,
        };
        connection.turn_within(State::Idle, IDLE_TIME, &mut self.shared);
        self.connections.insert(token, connection);
    }

    fn work(&mut self, token: usize) {
        if let Some(connection) = self.connections.get_mut(&token)
            && !connection.work(&mut self.shared)
        {
            self.remove(token);
        }
    }

    fn remove(&mut self, token: usize) {
        if let Some(mut connection) = self.connections.remove(&token) {
            connection.count(0, &mut self.shared);
            if let State::Answering(id) = connection.state {
                self.shared.answering.remove(&id);
            }
            connection.turn(State::Closing, None, &mut self.shared);
            self.lose();
        }
    }

    /// Lets connections go on once there is room for what they have.
    fn release(&mut self) {
        if self.shared.together.has_too_much() {
            return;
        }
        for token in self.shared.held.drain(..) {
            if let Some(connection) = self.connections.get_mut(&token) {
                connection.is_held = false;
                self.shared.ready.push(token);
            }
        }
    }

    /// Ends what has taken too long.
    fn end_late(&mut self) {
        while let Some((time, token)) = self.shared.first_deadline()
            && time <= self.shared.now
        {
            let connection = self.connections.get_mut(&token);
            match connection.map(|connection| connection.end_late(&mut self.shared)) {
                Some(Next::Work) => self.work(token),
                _ => self.remove(token),
            }
        }
    }
}

impl Shared {
    fn look_at_listener(&mut self, token: Token) {
        for (&number, server) in &mut self.servers {
            if let Takes::All { has_more, .. } = &mut server.state
                && listener_token(number) == token
            {
                *has_more = true;
            }
        }
    }

    /// Whether there may be connections to accept.
    fn has_more(&self) -> bool {
        let mut servers = self.servers.values();
        servers.any(|server| matches!(server.state, Takes::All { has_more: true, .. }))
    }

    /// The connection that has taken too long next, and when.
    fn first_deadline(&self) -> Option<(Instant, usize)> {
        let idle = self.together.idle(self.number).first().copied();
        self.deadlines
            .first()
            .copied()
            .into_iter()
            .chain(idle)
            .min()
    }

    /// Does something with the deadlines for this state.
    fn times(&mut self, state: State, change: impl FnOnce(&mut BTreeSet<Idle>) -> bool) {
        match state {
            State::Idle => change(&mut self.together.idle(self.number)),
            _ => change(&mut self.deadlines),
        };
    }
}

impl Connection {
    /// Does what is possible now. Gives false if the connection is over.
    fn work(&mut self, all: &mut Shared) -> bool {
        for _ in 0..TURN {
            let next = match self.state {
                _ if !self.out.is_empty() => self.write(all),
                State::Idle | State::Head | State::Body => self.read(all),
                State::Answering(_) => Next::Wait,
                State::Writing => self.end_response(all),
                State::Closing => self.wait_for_end(all),
            };
            match next {
                Next::Work => {}
                Next::Wait => return true,
                Next::End => return false,
            }
        }
        all.ready.push(self.token);
        true
    }

    fn write(&mut self, all: &mut Shared) -> Next {
        if !self.is_writable {
            return Next::Wait;
        }
        let rest = &self.out[self.written..];
        match self.stream.write(&rest[..rest.len().min(PIECE)]) {
            Ok(size) => {
                self.written += size;
                if self.written == self.out.len() {
                    (self.out, self.written) = (Vec::new(), 0);
                } else if self.state == State::Writing {
                    self.turn_within(State::Writing, IDLE_TIME, all);
                }
                Next::Work
            }
            Err(error) => {
                self.is_writable = false;
                Self::after(error)
            }
        }
    }

    /// What is possible after an error, if it is one.
    fn after(error: io::Error) -> Next {
        match error.kind() {
            ErrorKind::WouldBlock => Next::Work,
            // For example because the client is gone.
            _ => Next::End,
        }
    }

    /// Gets on with the next request.
    fn read(&mut self, all: &mut Shared) -> Next {
        let Some(server) = all.servers.get(&self.server) else {
            return Next::End;
        };
        let (is_last, at_most) = (!matches!(server.state, Takes::All { .. }), server.at_most);
        if matches!(server.state, Takes::None) {
            return Next::End;
        }
        match self.reader.step() {
            Step::Request(message) => return self.hand_over(*message, all),
            Step::Refuse(status) => return self.refuse(status, all),
            Step::More => {}
        }
        let is_too_much = self.is_readable && self.bytes == 0 && all.together.has_too_much();
        if self.state == State::Idle && (is_too_much || !self.reader.is_empty()) {
            self.begin = all.now;
            let time = if is_too_much {
                at_most
            } else {
                at_most.min(HEAD_TIME)
            };
            self.turn_within(State::Head, time, all);
        }
        if self.state == State::Head && self.reader.has_head() {
            self.count(self.reader.body_size(), all);
            self.turn(State::Body, self.begin.checked_add(at_most), all);
            if self.reader.has_to_go_on() {
                self.out = GO_ON.to_vec();
                return Next::Work;
            }
        }
        if !self.is_readable {
            return match self.state == State::Idle && is_last {
                true => Next::End,
                false => Next::Wait,
            };
        }
        if is_too_much {
            if !std::mem::replace(&mut self.is_held, true) {
                all.held.push(self.token);
            }
            return Next::Wait;
        }
        match self.stream.read(&mut all.buffer) {
            Ok(0) if self.reader.is_empty() => Next::End,
            Ok(0) => self.refuse(400, all),
            Ok(size) => {
                self.reader.feed(&all.buffer[..size]);
                Next::Work
            }
            Err(error) => {
                self.is_readable = false;
                Self::after(error)
            }
        }
    }

    fn hand_over(&mut self, message: Message, all: &mut Shared) -> Next {
        // So `thread_of` finds this one.
        all.count += 1;
        let id = all.count * all.together.parts.len() as u64 + all.number as u64;
        all.answering.insert(id, self.token);
        self.is_last = message.close;
        self.only_head = message.only_head;
        self.count(message.request.body.len(), all);
        self.turn(State::Answering(id), None, all);
        // Nobody is there to read it if the program has just ended.
        all.events.tell(Event::Arrived {
            server: self.server,
            id,
            request: message.request,
        });
        Next::Wait
    }

    /// Answers without the program, and ends the connection after that.
    fn refuse(&mut self, status: u16, all: &mut Shared) -> Next {
        self.was_refused = true;
        self.is_last = true;
        self.respond(Response::empty(status), all);
        Next::Work
    }

    fn respond(&mut self, response: Response, all: &mut Shared) {
        let server = all.servers.get(&self.server);
        self.is_last |= !server.is_some_and(|server| matches!(server.state, Takes::All { .. }));
        let bytes = http1::response(&response, self.is_last, self.only_head, crate::unix_time());
        self.count(bytes.len(), all);
        match self.out.is_empty() {
            true => self.out = bytes,
            // The client was told to send the body, but does not listen.
            false => self.out.extend(bytes),
        }
        self.turn_within(State::Writing, IDLE_TIME, all);
    }

    /// The response is out.
    fn end_response(&mut self, all: &mut Shared) -> Next {
        self.count(0, all);
        if !self.is_last {
            self.turn_within(State::Idle, IDLE_TIME, all);
            return Next::Work;
        }
        self.turn_within(State::Closing, LINGER_TIME, all);
        match self.stream.shutdown(Shutdown::Write) {
            Ok(()) => Next::Work,
            Err(_) => Next::End,
        }
    }

    fn wait_for_end(&mut self, all: &mut Shared) -> Next {
        if !self.is_readable {
            // Without a reason to expect more, there is no need to wait.
            return match self.was_refused {
                true => Next::Wait,
                false => Next::End,
            };
        }
        match self.stream.read(&mut all.buffer) {
            Ok(0) => Next::End,
            Ok(_) => Next::Work,
            Err(error) => {
                self.is_readable = false;
                Self::after(error)
            }
        }
    }

    /// Its time is up.
    fn end_late(&mut self, all: &mut Shared) -> Next {
        match self.state {
            State::Head | State::Body if self.is_held => self.refuse(503, all),
            State::Head | State::Body => self.refuse(408, all),
            _ => Next::End,
        }
    }

    /// Changes how many bytes count for this connection.
    fn count(&mut self, bytes: usize, all: &mut Shared) {
        all.together.count(self.bytes, bytes);
        self.bytes = bytes;
    }

    fn turn_within(&mut self, state: State, time: Duration, all: &mut Shared) {
        self.turn(state, all.now.checked_add(time), all);
    }

    fn turn(&mut self, state: State, deadline: Option<Instant>, all: &mut Shared) {
        if let Some(last) = self.deadline {
            all.times(self.state, |times| times.remove(&(last, self.token)));
        }
        (self.state, self.deadline) = (state, deadline);
        if let Some(next) = deadline {
            all.times(state, |times| times.insert((next, self.token)));
        }
    }
}
