//! The requests that a program sends, in a thread of their own.
//!
//! Each needs a connection. If an idle one leads to the same place, it takes that.
//! Otherwise the thread looks up the addresses of the place, and tries one after the other.
//!
//! A program has to know whether the other side can have seen a request that failed. So this
//! keeps track of the moment from which on that is possible.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{self, BufRead, ErrorKind, Read, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cns_vm::{Address, Event, Response, SendError};
use mio::net::TcpStream;
use mio::{Events, Interest, Poll, Token};
use rustls::ClientConnection;

use crate::events::ToProgram;
use crate::http1::{Answers, Wrong};
use crate::network::{
    Caller, LOOKUP_FILES, ORDERS, Orders, SHORTAGE_TIME, has_room, is_no_room, note_shortage,
    plain_host, was_short,
};
use crate::tls;

/// What the thread has to do.
pub enum Order {
    Send(Sending),
    /// The program no longer waits for the answer to this request.
    HangUp(u64),
    /// Somebody has looked up a place.
    Found(Address, Found),
}

/// What came of looking up a place.
pub enum Found {
    Addresses(Vec<SocketAddr>),
    /// The reason.
    Nothing(String),
    /// Nobody can look now, as this program has too many files open.
    NoRoom,
}

impl Found {
    /// Looks up a place in this way. The system has to open files for that. Without room for them, it says the same as about
    /// a place that is not there.
    fn by(look: impl Fn() -> Result<Vec<SocketAddr>, String>) -> Self {
        let mut tries = 0;
        loop {
            tries += 1;
            let start = Instant::now();
            let why = match look() {
                Ok(addresses) => return Found::Addresses(addresses),
                Err(_) if !has_room() => return Found::NoRoom,
                Err(why) => why,
            };
            // Others can have closed theirs since then.
            let is_sure = !was_short() || start.elapsed() > SHORTAGE_TIME;
            if is_sure || tries == MAX_TRIES {
                return Found::Nothing(why);
            }
            std::thread::sleep(RETRY_TIME);
        }
    }
}

/// A request on its way.
pub struct Sending {
    pub id: u64,
    pub to: Address,
    pub bytes: Vec<u8>,
    pub only_head: bool,
    /// True if it only reads something, so that sending it twice does no harm.
    pub can_repeat: bool,
    pub max_body: usize,
    pub start: Start,
    /// True once it was allowed to go out.
    pub has_started: bool,
    /// True once the other side may have seen some of it.
    pub was_seen: bool,
}

/// Either a request goes out, or the program gives up before that. Whoever comes first
/// decides, so both sides know which it was.
#[derive(Clone, Default)]
pub struct Start(Arc<AtomicBool>);

impl Start {
    /// Gives true if the other side has not done this before.
    pub fn take(&self) -> bool {
        !self.0.swap(true, Ordering::AcqRel)
    }
}

/// How many connections there can be, if the system allows that many.
const MAX_CONNECTIONS: usize = 10_000;

/// How many places to look up at the same time. Each takes a thread while it lasts.
const MAX_LOOKUPS: usize = 64;

/// How many bytes of answers there can be that are not complete. Above that, only the
/// oldest one goes on.
const MAX_BYTES: usize = 256 << 20;

/// How long an address can take before the next one is tried as well.
const NEXT_TIME: Duration = Duration::from_millis(250);

/// How long a connection stays open without being used.
const IDLE_TIME: Duration = Duration::from_secs(30);

/// How many idle connections to the same place can stay that long.
const MAX_IDLE: usize = 100;

/// How long the others stay. If a program sends many requests at once, more of them follow
/// in most cases, and new connections would take longer.
const CROWD_TIME: Duration = Duration::from_secs(1);

/// How long an idle connection is good for a request that cannot be repeated. The other
/// side could close it at the same moment, and then nobody would know what happened. No
/// usual server does that so early.
const SAFE_TIME: Duration = Duration::from_secs(1);

/// When to try again if there is no room for another connection or lookup.
const RETRY_TIME: Duration = Duration::from_millis(50);

/// How often to look up a place that is not there, if there was no room.
const MAX_TRIES: usize = 20;

/// How many bytes to read or write at once.
const PIECE: usize = 16 << 10;

/// How many times one connection can do so before it is the turn of the others.
const TURN: usize = 32;

pub struct Thread {
    poll: Poll,
    orders: Orders<Order>,
    /// For the threads that look something up.
    to_self: Caller<Order>,
    events: ToProgram,
    /// The requests that wait until somebody has looked up their place.
    lookups: HashMap<Address, Vec<Sending>>,
    /// The places that nobody looks up yet, and how many others are being looked up.
    unknown: VecDeque<Address>,
    looking: usize,
    /// The places for which there was no room.
    postponed: Vec<Address>,
    /// The requests that are looking for a connection.
    dials: HashMap<u64, Dial>,
    /// Which of them a new connection is for.
    tries: HashMap<usize, u64>,
    /// Those for which there is no room.
    waiting: VecDeque<u64>,
    connections: HashMap<usize, Connection>,
    /// Which connection has a request.
    busy: HashMap<u64, usize>,
    /// Those that have none. The last one was used last.
    idle: HashMap<Address, Vec<usize>>,
    alarms: BTreeSet<(Instant, Alarm)>,
    /// How many connections there have been.
    count: usize,
    shared: Shared,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Alarm {
    /// To try the next address for a request.
    Dial(u64),
    /// To close an idle connection.
    Idle(usize),
    /// To look up what there was no room for.
    LookUp,
}

/// The search for a connection.
struct Dial {
    request: Sending,
    left: VecDeque<SocketAddr>,
    /// The connections that are not there yet.
    tries: Vec<(usize, TcpStream)>,
    /// When to try the next address, even if these go on.
    next: Option<Instant>,
    /// Why the first address did not work.
    why: Option<io::Error>,
}

/// What a connection needs to know of the others.
struct Shared {
    /// The time when this round started.
    now: Instant,
    /// The connections that could go on at once.
    ready: Vec<usize>,
    /// How many bytes of answers all connections have, and which ones have some.
    bytes: usize,
    readers: BTreeSet<usize>,
    /// The connections that wait until these are fewer.
    held: BTreeSet<usize>,
    buffer: Box<[u8]>,
}

struct Connection {
    token: usize,
    to: Address,
    wire: Wire,
    /// Nothing if it is idle.
    request: Option<Sending>,
    /// How many bytes of it have gone out.
    sent: usize,
    /// True if no more can.
    is_deaf: bool,
    answers: Answers,
    /// True if it has had an answer before.
    was_used: bool,
    idle_since: Instant,
    /// When it is closed if nobody uses it.
    idle_until: Instant,
    /// How many bytes of its answer count.
    bytes: usize,
}

/// What a connection can do next.
enum Next {
    /// Something, at once.
    Work,
    /// Nothing, until something happens.
    Wait,
    /// Its request has an answer.
    Done {
        response: Response,
        /// True if it can have another request.
        is_open: bool,
    },
    /// Its request will not get one.
    Lost(String),
    /// What it got is no answer.
    Bad(SendError),
}

/// Bytes in both directions, with or without TLS.
struct Wire {
    stream: TcpStream,
    /// False once the system has said that it has nothing to read or no room to write. It
    /// says when that changes, but only once.
    is_readable: bool,
    is_writable: bool,
    tls: Option<Box<ClientConnection>>,
    /// What TLS wants to send, and how much of that is gone.
    out: Vec<u8>,
    written: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Got {
    Something,
    /// There is nothing now.
    Nothing,
    /// There will be nothing else.
    End,
    /// The same, but it is not certain that the other side wanted that. Only TLS can tell.
    Cut,
}

impl Thread {
    pub fn new(
        poll: Poll,
        orders: Orders<Order>,
        to_self: Caller<Order>,
        events: ToProgram,
    ) -> Thread {
        Thread {
            poll,
            orders,
            to_self,
            events,
            lookups: HashMap::new(),
            unknown: VecDeque::new(),
            looking: 0,
            postponed: Vec::new(),
            dials: HashMap::new(),
            tries: HashMap::new(),
            waiting: VecDeque::new(),
            connections: HashMap::new(),
            busy: HashMap::new(),
            idle: HashMap::new(),
            alarms: BTreeSet::new(),
            count: 0,
            shared: Shared {
                now: Instant::now(),
                ready: Vec::new(),
                bytes: 0,
                readers: BTreeSet::new(),
                held: BTreeSet::new(),
                buffer: vec![0; PIECE].into(),
            },
        }
    }

    /// Goes on until the program ends.
    pub fn run(mut self) {
        let mut events = Events::with_capacity(1024);
        loop {
            match self.poll.poll(&mut events, self.time_to_wait()) {
                Err(error) if error.kind() != ErrorKind::Interrupted => {
                    panic!("cannot wait for the network: {error}")
                }
                _ => self.shared.now = Instant::now(),
            }
            for event in &events {
                let token = event.token().0;
                if let Some(connection) = self.connections.get_mut(&token) {
                    let wire = &mut connection.wire;
                    wire.is_readable |= event.is_readable() || event.is_read_closed();
                    wire.is_writable |= event.is_writable() || event.is_write_closed();
                    self.shared.ready.push(token);
                } else {
                    self.look_at_try(token);
                }
            }
            self.orders.hear();
            while let Some(order) = self.orders.next() {
                match order {
                    Order::Send(request) => self.send(request),
                    Order::HangUp(id) => self.hang_up(id),
                    Order::Found(to, found) => {
                        self.looking -= 1;
                        self.found(to, found);
                    }
                }
            }
            for token in std::mem::take(&mut self.shared.ready) {
                self.work(token);
            }
            self.ring();
            self.try_waiting();
            self.shared.release();
            // At the end, as all of this can make some necessary.
            self.start_lookups();
        }
    }

    /// How long nothing has to be done, unless something happens. No limit if this
    /// gives nothing.
    fn time_to_wait(&self) -> Option<Duration> {
        if !self.shared.ready.is_empty() {
            return Some(Duration::ZERO);
        }
        let alarm = self.alarms.first();
        let alarm = alarm.map(|(time, _)| time.saturating_duration_since(Instant::now()));
        let retry = (!self.waiting.is_empty()).then_some(RETRY_TIME);
        alarm.into_iter().chain(retry).min()
    }

    /// Does what it is time for.
    fn ring(&mut self) {
        while let Some(&(time, alarm)) = self.alarms.first()
            && time <= self.shared.now
        {
            self.alarms.pop_first();
            match alarm {
                Alarm::Idle(token) => self.close(token),
                Alarm::LookUp => self.unknown.extend(self.postponed.drain(..)),
                Alarm::Dial(id) => {
                    let dial = self.dials.remove(&id);
                    self.try_next(dial.expect("without it, there is no alarm"));
                }
            }
        }
    }

    fn send(&mut self, request: Sending) {
        match self.take_idle(&request) {
            Some(token) => self.start(token, request),
            None => self.look_up(request),
        }
    }

    /// An idle connection that is good enough for this request.
    fn take_idle(&mut self, request: &Sending) -> Option<usize> {
        // If the request may have been seen, this is not the first try. That should not end
        // in the same way.
        if request.was_seen {
            return None;
        }
        loop {
            let &token = self.idle.get(&request.to)?.last()?;
            let since = self.connections[&token].idle_since;
            if !request.can_repeat && since + SAFE_TIME < self.shared.now {
                return None;
            }
            self.wake(token);
            let connection = self.connections.get_mut(&token);
            let connection = connection.expect("it was idle");
            if connection.is_open(&mut self.shared) {
                return Some(token);
            }
            self.close(token);
        }
    }

    /// Takes a connection off the idle ones, if it is one of them.
    fn wake(&mut self, token: usize) {
        let connection = &self.connections[&token];
        let alarm = Alarm::Idle(token);
        self.alarms.remove(&(connection.idle_until, alarm));
        if let Some(idle) = self.idle.get_mut(&connection.to) {
            idle.retain(|&other| other != token);
            if idle.is_empty() {
                self.idle.remove(&connection.to);
            }
        }
    }

    /// Gives a request to a connection that has none.
    fn start(&mut self, token: usize, request: Sending) {
        let connection = self.connections.get_mut(&token);
        let connection = connection.expect("it is there");
        self.busy.insert(request.id, token);
        connection.answers = Answers::new(request.only_head, request.max_body);
        connection.sent = 0;
        connection.is_deaf = false;
        connection.request = Some(request);
        self.shared.ready.push(token);
    }

    /// Finds out where the place of a request is.
    fn look_up(&mut self, request: Sending) {
        let to = &request.to;
        if !to.secure
            && let Ok(ip) = plain_host(&to.host).parse()
        {
            let address = SocketAddr::new(ip, to.port);
            return self.dial(request, &[address]);
        }
        let same = self.lookups.entry(to.clone()).or_default();
        if same.is_empty() {
            self.unknown.push_back(to.clone());
        }
        same.push(request);
    }

    fn start_lookups(&mut self) {
        while self.looking < MAX_LOOKUPS
            && let Some(to) = self.unknown.pop_front()
        {
            // The requests can be gone.
            if !self.lookups.contains_key(&to) {
                continue;
            }
            let to_self = self.to_self.clone();
            let place = to.clone();
            let named = std::thread::Builder::new().name("lookup".to_string());
            let started = named.spawn(move || {
                let found = Found::by(|| addresses(&place));
                // Nobody waits for this if the program has just ended.
                to_self.order(Order::Found(place, found));
            });
            match started {
                Ok(_) => self.looking += 1,
                Err(error) => {
                    let why = format!("cannot look for `{}`: {error}", to.host);
                    self.found(to, Found::Nothing(why));
                }
            }
        }
    }

    fn found(&mut self, to: Address, found: Found) {
        let addresses = match found {
            Found::Addresses(addresses) => Ok(addresses),
            Found::Nothing(why) => Err(why),
            Found::NoRoom => {
                for _ in 0..LOOKUP_FILES {
                    self.close_idle();
                }
                self.postponed.push(to);
                let next = self.shared.now + RETRY_TIME;
                self.alarms.insert((next, Alarm::LookUp));
                return;
            }
        };
        for request in self.lookups.remove(&to).unwrap_or_default() {
            match &addresses {
                Ok(addresses) => self.dial(request, addresses),
                Err(why) => self.fail(request, why.clone()),
            }
        }
    }

    fn dial(&mut self, request: Sending, addresses: &[SocketAddr]) {
        self.try_next(Dial {
            request,
            left: addresses.iter().copied().collect(),
            tries: Vec::new(),
            next: None,
            why: None,
        });
    }

    /// Tries the next address for a request. If all of them have failed, so has the
    /// request.
    fn try_next(&mut self, mut dial: Dial) {
        let id = dial.request.id;
        self.forget_alarm(&mut dial);
        while let Some(address) = dial.left.pop_front() {
            match self.open(address) {
                Ok((token, stream)) => {
                    dial.tries.push((token, stream));
                    self.tries.insert(token, id);
                    if !dial.left.is_empty() {
                        let next = self.shared.now + NEXT_TIME;
                        dial.next = Some(next);
                        self.alarms.insert((next, Alarm::Dial(id)));
                    }
                    break;
                }
                Err(error) if is_no_room(&error) => {
                    dial.left.push_front(address);
                    self.waiting.push_back(id);
                    break;
                }
                Err(error) => {
                    dial.why.get_or_insert(error);
                }
            }
        }
        if !dial.tries.is_empty() || !dial.left.is_empty() {
            self.dials.insert(id, dial);
            return;
        }
        let Address { host, port, .. } = &dial.request.to;
        let why = match dial.why {
            Some(error) if error.kind() != ErrorKind::ConnectionRefused => {
                format!("cannot connect to {host}, port {port}: {error}")
            }
            _ => format!("nothing answers at {host}, port {port}"),
        };
        self.fail(dial.request, why);
    }

    fn forget_alarm(&mut self, dial: &mut Dial) {
        if let Some(next) = dial.next.take() {
            self.alarms.remove(&(next, Alarm::Dial(dial.request.id)));
        }
    }

    /// Starts a new connection. If there is no room for it, idle ones have to go.
    fn open(&mut self, address: SocketAddr) -> io::Result<(usize, TcpStream)> {
        loop {
            match self.connect(address) {
                Err(error) if is_no_room(&error) && self.close_idle() => {}
                result => return result,
            }
        }
    }

    /// Closes the connection that was not used for the longest time. Gives false if none
    /// is idle.
    fn close_idle(&mut self) -> bool {
        let mut alarms = self.alarms.iter();
        let first = alarms.find_map(|&(_, alarm)| match alarm {
            Alarm::Idle(token) => Some(token),
            _ => None,
        });
        first.map(|token| self.close(token)).is_some()
    }

    fn connect(&mut self, address: SocketAddr) -> io::Result<(usize, TcpStream)> {
        if self.connections.len() + self.tries.len() >= MAX_CONNECTIONS {
            return Err(ErrorKind::QuotaExceeded.into());
        }
        let mut stream = TcpStream::connect(address).inspect_err(note_shortage)?;
        self.count += 1;
        let token = ORDERS.0 + self.count;
        let wanted = Interest::READABLE | Interest::WRITABLE;
        let registry = self.poll.registry();
        registry.register(&mut stream, Token(token), wanted)?;
        Ok((token, stream))
    }

    /// Something has happened to a connection that was not there yet.
    fn look_at_try(&mut self, token: usize) {
        // The search can be over.
        let Some(id) = self.tries.get(&token) else {
            return;
        };
        let dial = self.dials.remove(id);
        let mut dial = dial.expect("it has not found anything yet");
        let mut tries = dial.tries.iter();
        let at = tries.position(|&(other, _)| other == token);
        let at = at.expect("it has tried this one");
        let stream = &dial.tries[at].1;
        let error = stream.take_error().unwrap_or_else(Some);
        if error.is_none() && stream.peer_addr().is_err() {
            // It still takes a while.
            self.dials.insert(dial.request.id, dial);
            return;
        }
        let (_, stream) = dial.tries.swap_remove(at);
        self.tries.remove(&token);
        if let Some(error) = error {
            dial.why.get_or_insert(error);
            return self.try_next(dial);
        }
        let request = self.end_dial(dial);
        match Wire::new(stream, &request.to) {
            Ok(wire) => {
                let connection = Connection {
                    token,
                    to: request.to.clone(),
                    wire,
                    request: None,
                    sent: 0,
                    is_deaf: false,
                    answers: Answers::new(false, 0),
                    was_used: false,
                    idle_since: self.shared.now,
                    idle_until: self.shared.now,
                    bytes: 0,
                };
                self.connections.insert(token, connection);
                self.start(token, request);
            }
            Err(why) => self.fail(request, why),
        }
    }

    /// Ends the search for a connection.
    fn end_dial(&mut self, mut dial: Dial) -> Sending {
        self.forget_alarm(&mut dial);
        for (token, _) in &dial.tries {
            self.tries.remove(token);
        }
        dial.request
    }

    /// Goes on with those for which there was no room.
    fn try_waiting(&mut self) {
        while let Some(id) = self.waiting.pop_front() {
            // It may have found something, or it was told to stop.
            let Some(dial) = self.dials.remove(&id) else {
                continue;
            };
            if let Some(token) = self.take_idle(&dial.request) {
                let request = self.end_dial(dial);
                self.start(token, request);
                continue;
            }
            let others = self.waiting.len();
            self.try_next(dial);
            if self.waiting.len() > others {
                // It is still the first one.
                self.waiting.rotate_right(1);
                return;
            }
        }
    }

    fn work(&mut self, token: usize) {
        let Some(connection) = self.connections.get_mut(&token) else {
            return;
        };
        if connection.request.is_none() {
            if !connection.is_open(&mut self.shared) {
                self.close(token);
            }
            return;
        }
        let next = connection.work(&mut self.shared);
        if let Next::Work | Next::Wait = next {
            if let Next::Work = next {
                self.shared.ready.push(token);
            }
            return;
        }
        let request = connection.request.take().expect("it is there");
        // If the other side has closed it, that was most likely before it saw the request.
        let is_stale = connection.was_used && connection.answers.is_empty();
        self.busy.remove(&request.id);
        if let Next::Done { is_open: true, .. } = next {
            self.rest(token);
        } else {
            self.close(token);
        }
        match next {
            Next::Done { response, .. } => self.answer(request.id, Ok(response)),
            Next::Lost(_) if is_stale && (request.can_repeat || !request.was_seen) => {
                self.send(request);
            }
            Next::Lost(why) => self.fail(request, why),
            Next::Bad(error) => self.answer(request.id, Err(error)),
            Next::Work | Next::Wait => unreachable!("this goes on"),
        }
    }

    /// Keeps a connection for other requests.
    fn rest(&mut self, token: usize) {
        let connection = self.connections.get_mut(&token);
        let connection = connection.expect("it was used just now");
        connection.count(0, &mut self.shared);
        connection.was_used = true;
        let idle = self.idle.entry(connection.to.clone()).or_default();
        let time = match idle.len() < MAX_IDLE {
            true => IDLE_TIME,
            false => CROWD_TIME,
        };
        idle.push(token);
        connection.idle_since = self.shared.now;
        connection.idle_until = self.shared.now + time;
        let alarm = Alarm::Idle(token);
        self.alarms.insert((connection.idle_until, alarm));
        // If there is something else to read, it is not from anybody who knows HTTP.
        self.shared.ready.push(token);
    }

    fn close(&mut self, token: usize) {
        self.wake(token);
        if let Some(mut connection) = self.connections.remove(&token) {
            connection.count(0, &mut self.shared);
            connection.wire.end();
        }
    }

    fn hang_up(&mut self, id: u64) {
        if let Some(token) = self.busy.remove(&id) {
            self.close(token);
        } else if let Some(dial) = self.dials.remove(&id) {
            self.end_dial(dial);
        } else {
            self.lookups.retain(|_, requests| {
                requests.retain(|request| request.id != id);
                !requests.is_empty()
            });
        }
    }

    fn fail(&self, request: Sending, why: String) {
        let error = match request.was_seen {
            true => SendError::NoAnswer(why),
            false => SendError::NotSent(why),
        };
        self.answer(request.id, Err(error));
    }

    fn answer(&self, id: u64, result: Result<Response, SendError>) {
        // Nobody is there to read it if the program has just ended.
        self.events.tell(Event::Answered { id, result });
    }
}

/// Looks up a place. This can take long, as the system may have to ask others.
fn addresses(to: &Address) -> Result<Vec<SocketAddr>, String> {
    if to.secure {
        // This takes a while the first time, so it happens here.
        tls::config()?;
    }
    find(&to.host, to.port)
}

/// Finds out where a computer is. This can take many seconds.
pub fn find(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let found = (plain_host(host), port)
        .to_socket_addrs()
        .inspect_err(note_shortage);
    let found = found.map_err(|error| {
        let why = error.to_string();
        let why = why.trim_start_matches("failed to lookup address information: ");
        format!("cannot find `{host}`: {why}")
    });
    Ok(alternate(found?.collect()))
}

/// Puts the two kinds of addresses in turns. Often one of them does not work at all, and
/// then the other is next.
fn alternate(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let first = addresses.first().map(SocketAddr::is_ipv6);
    let (same, others): (Vec<_>, Vec<_>) = addresses
        .into_iter()
        .partition(|address| Some(address.is_ipv6()) == first);
    let (mut same, mut others) = (same.into_iter(), others.into_iter());
    let pairs = std::iter::from_fn(|| match (same.next(), others.next()) {
        (None, None) => None,
        pair => Some([pair.0, pair.1]),
    });
    pairs.flatten().flatten().collect()
}

impl Shared {
    fn can_read(&self, token: usize) -> bool {
        self.bytes <= MAX_BYTES || self.readers.first() == Some(&token)
    }

    /// Lets connections go on that had to wait.
    fn release(&mut self) {
        for token in std::mem::take(&mut self.held) {
            match self.can_read(token) {
                true => self.ready.push(token),
                false => drop(self.held.insert(token)),
            }
        }
    }
}

impl Connection {
    /// Does what is possible now.
    fn work(&mut self, all: &mut Shared) -> Next {
        for _ in 0..TURN {
            let has_written = self.write().unwrap_or_else(|_| {
                // There can still be an answer that says why.
                self.is_deaf = true;
                false
            });
            match self.read(all) {
                Next::Wait if has_written => {}
                Next::Work => {}
                next => return next,
            }
        }
        Next::Work
    }

    /// Lets out some of the request. Gives true if there may be room for more.
    fn write(&mut self) -> io::Result<bool> {
        let request = self.request.as_mut().expect("it is not idle");
        if self.is_deaf
            || !self.wire.flush()?
            || self.wire.is_starting()
            || self.sent == request.bytes.len()
        {
            return Ok(false);
        }
        if !request.has_started {
            if !request.start.take() {
                // The program has given up, and will say so in a moment.
                self.is_deaf = true;
                return Ok(false);
            }
            request.has_started = true;
        }
        let size = self.wire.write(&request.bytes[self.sent..])?;
        self.sent += size;
        request.was_seen |= size > 0;
        Ok(size > 0)
    }

    fn read(&mut self, all: &mut Shared) -> Next {
        if !self.wire.is_readable {
            return Next::Wait;
        }
        if !all.can_read(self.token) {
            all.held.insert(self.token);
            return Next::Wait;
        }
        let answers = &mut self.answers;
        let read = self.wire.read(&mut all.buffer, |bytes| answers.feed(bytes));
        self.count(self.answers.size(), all);
        let read = match read {
            Ok(Got::Nothing) => return Next::Wait,
            Ok(read) => read,
            Err(why) => return self.lost(&why),
        };
        match self.answers.next(read == Got::End) {
            Ok(Some(answer)) => {
                let request = self.request.as_ref().expect("it is not idle");
                let is_done = self.sent == request.bytes.len() && self.answers.is_empty();
                Next::Done {
                    response: answer.response,
                    is_open: read == Got::Something && is_done && !answer.close,
                }
            }
            Ok(None) if read == Got::Something => Next::Work,
            Ok(None) if self.wire.is_starting() => self.lost("the other side has ended it"),
            Ok(None) if self.answers.is_empty() => {
                self.lost("the connection ended without an answer")
            }
            Ok(None) => self.lost("the connection ended in the middle of the answer"),
            Err(wrong) => Next::Bad(self.wrong(wrong)),
        }
    }

    fn lost(&self, why: &str) -> Next {
        let Address { host, port, .. } = &self.to;
        Next::Lost(match self.wire.is_starting() {
            true => format!("there is no secure connection to {host}, port {port}: {why}"),
            false => why.to_string(),
        })
    }

    fn wrong(&self, wrong: Wrong) -> SendError {
        let most = self.request.as_ref().map_or(0, |request| request.max_body);
        let why = match wrong {
            Wrong::HeadTooLarge => return SendError::head_too_large(),
            Wrong::Form => "the answer is not valid HTTP/1.1".to_string(),
            Wrong::BodyTooLarge => format!("the answer has more than {} MiB", most >> 20),
            Wrong::NoText => return SendError::not_text(),
        };
        SendError::BadAnswer(why)
    }

    /// Whether an idle connection can have another request.
    fn is_open(&mut self, all: &mut Shared) -> bool {
        // The system may not have said yet that there is something.
        self.wire.is_readable = true;
        for _ in 0..TURN {
            let answers = &mut self.answers;
            let read = self.wire.read(&mut all.buffer, |bytes| answers.feed(bytes));
            match read {
                Ok(Got::Nothing) => return self.wire.flush().is_ok(),
                // TLS has something to say for itself from time to time.
                Ok(Got::Something) if self.answers.is_empty() => {}
                _ => return false,
            }
        }
        false
    }

    /// Changes how many bytes count for this connection.
    fn count(&mut self, bytes: usize, all: &mut Shared) {
        all.bytes = all.bytes - self.bytes + bytes;
        self.bytes = bytes;
        match bytes {
            0 => all.readers.remove(&self.token),
            _ => all.readers.insert(self.token),
        };
    }
}

impl Wire {
    fn new(stream: TcpStream, to: &Address) -> Result<Wire, String> {
        // Without this, it only takes longer.
        let _ = stream.set_nodelay(true);
        let tls = to.secure.then(|| tls::connect(to).map(Box::new));
        Ok(Wire {
            stream,
            is_readable: true,
            is_writable: true,
            tls: tls.transpose()?,
            out: Vec::new(),
            written: 0,
        })
    }

    /// Whether it is not certain yet who is on the other side.
    fn is_starting(&self) -> bool {
        self.tls.as_ref().is_some_and(|tls| tls.is_handshaking())
    }

    /// Lets out what TLS wants to send. Gives true once nothing of that is left.
    fn flush(&mut self) -> io::Result<bool> {
        let Some(tls) = &mut self.tls else {
            return Ok(true);
        };
        loop {
            if self.written == self.out.len() {
                self.out.clear();
                self.written = 0;
                if !tls.wants_write() {
                    return Ok(true);
                }
                tls.write_tls(&mut self.out)?;
            }
            match send(
                &mut self.stream,
                &mut self.is_writable,
                &self.out[self.written..],
            )? {
                0 => return Ok(false),
                size => self.written += size,
            }
        }
    }

    /// Takes some of these bytes, after `flush` has given true. Gives how many. With TLS, they
    /// go out with the next `flush`.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let bytes = &bytes[..bytes.len().min(PIECE)];
        match &mut self.tls {
            Some(tls) => tls.writer().write(bytes),
            None => send(&mut self.stream, &mut self.is_writable, bytes),
        }
    }

    /// Hands over what has arrived.
    fn read(&mut self, buffer: &mut [u8], mut found: impl FnMut(&[u8])) -> Result<Got, String> {
        if !self.is_readable {
            return Ok(Got::Nothing);
        }
        let size = match self.stream.read(buffer) {
            Ok(size) => size,
            Err(error) => {
                return match error.kind() {
                    ErrorKind::Interrupted => Ok(Got::Something),
                    ErrorKind::WouldBlock => {
                        self.is_readable = false;
                        Ok(Got::Nothing)
                    }
                    _ => Err(format!("the connection broke: {error}")),
                };
            }
        };
        let mut rest = &buffer[..size];
        let Some(tls) = &mut self.tls else {
            found(rest);
            return Ok(if size == 0 { Got::End } else { Got::Something });
        };
        if size == 0 {
            return Ok(Got::Cut);
        }
        while !rest.is_empty() {
            tls.read_tls(&mut rest).map_err(|error| error.to_string())?;
            let state = tls.process_new_packets();
            let state = state.map_err(|error| tls::why(&error))?;
            let mut reader = tls.reader();
            while let Ok(bytes) = reader.fill_buf()
                && !bytes.is_empty()
            {
                found(bytes);
                let size = bytes.len();
                reader.consume(size);
            }
            if state.peer_has_closed() {
                return Ok(Got::End);
            }
        }
        Ok(Got::Something)
    }

    /// Lets the other side know that this is the end, or what is wrong with it. That is
    /// only polite, so it does not have to work.
    fn end(&mut self) {
        if let Some(tls) = &mut self.tls {
            tls.send_close_notify();
            let _ = self.flush();
        }
    }
}

/// Lets out some of these bytes, and gives how many.
fn send(stream: &mut TcpStream, is_writable: &mut bool, bytes: &[u8]) -> io::Result<usize> {
    if !*is_writable {
        return Ok(0);
    }
    loop {
        match stream.write(bytes) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                *is_writable = false;
                return Ok(0);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// How often it looks, and what comes of it, if the first tries fail in this way.
    fn look(failing: usize, fail: impl Fn()) -> (usize, Result<usize, String>) {
        let tries = Cell::new(0);
        let found = Found::by(|| {
            tries.set(tries.get() + 1);
            if tries.get() > failing {
                return Ok(vec![SocketAddr::from(([127, 0, 0, 1], 80))]);
            }
            fail();
            Err("nobody has this name".to_string())
        });
        let result = match found {
            Found::Addresses(addresses) => Ok(addresses.len()),
            Found::Nothing(why) => Err(why),
            Found::NoRoom => unreachable!("this test has only a few files open"),
        };
        (tries.get(), result)
    }

    #[test]
    fn a_lookup_that_had_no_room_is_not_the_last_word() {
        let nobody = Err("nobody has this name".to_string());
        assert_eq!(look(0, || {}), (1, Ok(1)));
        assert_eq!(look(1, || {}), (1, nobody.clone()));
        // The connections of the client have noticed that there is none, and there is again when it is asked.
        let no_room = || note_shortage(&io::Error::from_raw_os_error(24));
        assert_eq!(look(3, no_room), (4, Ok(1)));
        // A name can also be wrong while others have no room, so this has an end.
        assert_eq!(look(usize::MAX, no_room), (MAX_TRIES, nobody));
    }
}
