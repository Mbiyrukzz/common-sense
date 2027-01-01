//! The network of this computer.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cns_vm::{Clock, Event, Listen, Network, NoNetwork, Outgoing, Response, SendError};
use mio::{Interest, Poll, Registry, Token, Waker};

use crate::client::{self, Sending, Start};
use crate::events::ToProgram;
use crate::{http1, server};

/// Tells a thread that there are orders.
pub const ORDERS: Token = Token(0);

/// How many connections can wait until the thread accepts them, if the system allows
/// that many.
const MAX_WAITING: i32 = 4096;

/// How many threads there can be for the servers of a program. As many as this are only busy if there are far more requests
/// than a program can deal with.
const MOST_THREADS: usize = 8;

/// Starts threads for the servers of a program and one for the requests that it sends, once it needs them.
pub struct RealNetwork {
    /// How many are for the servers.
    threads: usize,
    limits: server::Limits,
    servers: OnceCell<Servers>,
    client: OnceCell<Caller<client::Order>>,
    inbox: Inbox,
    /// The requests that have no answer yet.
    sent: RefCell<HashMap<u64, Start>>,
    /// True once a server had to stop. Others would have to do so at once.
    is_stopping: Cell<bool>,
}

/// What other threads have to say to a program.
struct Inbox {
    events: Receiver<Event>,
    /// How they can say it.
    to_program: ToProgram,
    /// What came while the program was waiting, or without the threads.
    ahead: RefCell<VecDeque<Event>>,
}

impl Inbox {
    fn new() -> Self {
        let (to_program, events) = mpsc::channel();
        Inbox {
            events,
            to_program: ToProgram::new(to_program),
            ahead: RefCell::default(),
        }
    }

    fn poll(&self) -> Option<Event> {
        let next = self.ahead.borrow_mut().pop_front();
        next.or_else(|| self.events.try_recv().ok())
    }

    /// Returns once there is something, or once the time is `until`.
    fn wait(&self, until: Option<i64>, clock: &dyn Clock) {
        let next = match until {
            None => Some(self.events.recv().expect("there is a sender")),
            Some(time) => {
                let left = time.saturating_sub(clock.elapsed()).max(0);
                let left = Duration::from_micros(left as u64);
                crate::on_time(left, |left| self.events.recv_timeout(left)).ok()
            }
        };
        self.ahead.borrow_mut().extend(next);
    }
}

/// For programs that do not use the network, but databases, which have something to say as well.
/// All of the rest is not there. So these programs do not have to contain it.
pub struct OnlyEvents(Inbox);

impl OnlyEvents {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        OnlyEvents(Inbox::new())
    }

    pub fn events(&self) -> ToProgram {
        self.0.to_program.clone()
    }
}

const NOTHING: NoNetwork = NoNetwork("this program does not use the network");

impl Network for OnlyEvents {
    fn listen(&self, server: u64, at: Listen) -> Result<(), String> {
        NOTHING.listen(server, at)
    }

    fn close(&self, _: u64) {}

    fn respond(&self, _: u64, _: Response) {}

    fn send(&self, id: u64, request: Outgoing, now: i64) -> Result<(), SendError> {
        NOTHING.send(id, request, now)
    }

    fn hang_up(&self, _: u64) -> bool {
        true
    }

    fn poll(&self, _: i64) -> Option<Event> {
        self.0.poll()
    }

    fn wait(&self, until: Option<i64>, clock: &dyn Clock) -> bool {
        self.0.wait(until, clock);
        true
    }
}

/// Tells a thread what to do.
pub struct Caller<Order> {
    orders: Sender<Order>,
    waker: Arc<Waker>,
    /// True if it will look at its orders soon.
    is_called: Arc<AtomicBool>,
}

impl<Order> Clone for Caller<Order> {
    fn clone(&self) -> Self {
        Caller {
            orders: self.orders.clone(),
            waker: Arc::clone(&self.waker),
            is_called: Arc::clone(&self.is_called),
        }
    }
}

impl<Order> Caller<Order> {
    pub fn order(&self, order: Order) {
        // The thread is there until it is told to end.
        let _ = self.orders.send(order);
        self.call();
    }

    /// Lets the thread look around, also without an order.
    pub fn call(&self) {
        // To ask the system takes longer than all of the rest, so this happens once for many orders.
        if !self.is_called.swap(true, Ordering::AcqRel) {
            self.waker.wake().expect("the thread can be woken");
        }
    }
}

/// What a thread was told to do.
pub struct Orders<Order> {
    orders: Receiver<Order>,
    is_called: Arc<AtomicBool>,
}

impl<Order> Orders<Order> {
    /// To be called before looking at them. Whoever sends another one from now on wakes the thread again.
    pub fn hear(&self) {
        self.is_called.swap(false, Ordering::AcqRel);
    }

    pub fn next(&self) -> Option<Order> {
        self.orders.try_recv().ok()
    }
}

/// What a thread waits with, how others can tell it something, and where it finds that.
fn ends<Order>() -> io::Result<(Poll, Caller<Order>, Orders<Order>)> {
    let poll = Poll::new()?;
    let waker = Arc::new(Waker::new(poll.registry(), ORDERS)?);
    let (sender, receiver) = mpsc::channel();
    let is_called = Arc::<AtomicBool>::default();
    let caller = Caller {
        orders: sender,
        waker,
        is_called: Arc::clone(&is_called),
    };
    let orders = Orders {
        orders: receiver,
        is_called,
    };
    Ok((poll, caller, orders))
}

fn start(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<JoinHandle<()>> {
    let named = std::thread::Builder::new().name(name.to_string());
    named.spawn(move || {
        // Without it, the program could wait forever.
        if catch_unwind(AssertUnwindSafe(run)).is_err() {
            std::process::abort();
        }
    })
}

/// The threads for the servers of a program.
struct Servers {
    together: Arc<server::Together>,
    threads: Vec<JoinHandle<()>>,
    /// Where the first one, which accepts all connections, learns of them.
    registry: Registry,
}

impl Servers {
    fn start(count: usize, limits: server::Limits, events: &ToProgram) -> io::Result<Self> {
        let ends = (0..count).map(|_| ends()).collect::<io::Result<Vec<_>>>()?;
        let callers = ends.iter().map(|(_, caller, _)| caller.clone());
        let together = Arc::new(server::Together::new(callers.collect(), limits));
        let mut servers = Servers {
            together: Arc::clone(&together),
            threads: Vec::new(),
            registry: ends[0].0.registry().try_clone()?,
        };
        for (number, (poll, _, orders)) in ends.into_iter().enumerate() {
            let together = Arc::clone(&together);
            let thread = server::Thread::new(number, poll, orders, together, events.clone())?;
            // If this fails, those that are there end.
            servers.threads.push(start("server", || thread.run())?);
        }
        Ok(servers)
    }

    /// Tells it to all of them, and to the first one last. So the others know of a server before they get connections of it.
    fn order_all(&self, order: impl Fn() -> server::Order) {
        for caller in self.together.callers.iter().rev() {
            caller.order(order());
        }
    }
}

/// Waits until the last responses are out, but not for long.
impl Drop for Servers {
    fn drop(&mut self) {
        self.order_all(|| server::Order::Finish);
        for thread in self.threads.drain(..) {
            // If it has failed, the program has ended.
            let _ = thread.join();
        }
    }
}

/// What is there, or what `make` makes.
fn get_or_make<T>(cell: &OnceCell<T>, make: impl FnOnce() -> io::Result<T>) -> io::Result<&T> {
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    let value = make()?;
    Ok(cell.get_or_init(|| value))
}

/// The name of a computer as the system wants it. There, the brackets of an IPv6 address are not a
/// part of it.
pub fn plain_host(host: &str) -> &str {
    let inside = host.strip_prefix('[');
    let inside = inside.and_then(|host| host.strip_suffix(']'));
    inside.unwrap_or(host)
}

/// How many files it can take to look something up.
pub const LOOKUP_FILES: usize = 8;

/// Whether the system lets this program open as many. If not, that can be why something
/// did not work, whatever the error says.
pub fn has_room() -> bool {
    let open = |_| UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).inspect_err(note_shortage);
    let files: Vec<_> = (0..LOOKUP_FILES).map(open).collect();
    files.iter().all(Result::is_ok)
}

/// Whether an error only says that there are too many connections, or files.
pub fn is_no_room(error: &io::Error) -> bool {
    // Rust has no names for these: ENFILE and EMFILE, and what Windows says.
    const TOO_MANY: [i32; 3] = [23, 24, 10024];
    let number = error.raw_os_error();
    error.kind() == ErrorKind::QuotaExceeded || number.is_some_and(|n| TOO_MANY.contains(&n))
}

/// When there last was no room for a file.
static SHORTAGE: Mutex<Option<Instant>> = Mutex::new(None);

/// How long after that something can have failed because of it. Without a file, a lookup fails much sooner than this, and
/// without an answer from others much later.
pub const SHORTAGE_TIME: Duration = Duration::from_secs(3);

/// Remembers it if this is why something did not work.
pub fn note_shortage(error: &io::Error) {
    if is_no_room(error) {
        *SHORTAGE.lock().unwrap() = Some(Instant::now());
    }
}

/// Whether there was no room just now. If something did not work, that can be why, even if there is room again.
pub fn was_short() -> bool {
    let last = *SHORTAGE.lock().unwrap();
    last.is_some_and(|last| last.elapsed() < SHORTAGE_TIME)
}

/// Opens a port such that `MAX_WAITING` connections can wait there. Otherwise, there would be 128. If many clients come at once, that
/// is too few, and some would only try again after a second.
#[cfg(not(windows))]
fn listen_at(at: (&str, u16)) -> io::Result<TcpListener> {
    let listener = TcpListener::bind(at)?;
    socket2::SockRef::from(&listener).listen(MAX_WAITING)?;
    Ok(listener)
}

/// The same for Windows, which only takes the first number that somebody gives, and does not wait for clients that find no room. A
/// number below 0 stands for that many, and otherwise the system would choose.
#[cfg(windows)]
fn listen_at(at: (&str, u16)) -> io::Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    use std::net::{SocketAddr, ToSocketAddrs};

    // Windows would take `[::1]x`, and not look at the rest.
    if at.0.contains(['[', ']']) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let open = |at: SocketAddr| {
        let socket = Socket::new(Domain::for_address(at), Type::STREAM, None)?;
        socket.bind(&at.into())?;
        socket.listen(-MAX_WAITING)?;
        Ok(socket.into())
    };
    // A name can have several addresses, and the first one that works is enough.
    let mut result = Err(ErrorKind::AddrNotAvailable.into());
    for at in at.to_socket_addrs()? {
        result = open(at);
        if result.is_ok() {
            break;
        }
    }
    result
}

impl RealNetwork {
    /// For a program that runs its tasks in as many threads as this. Half as many for the network can keep them busy, and more would
    /// only take time from them.
    pub fn new(threads: usize) -> Self {
        RealNetwork {
            threads: threads.div_ceil(2).clamp(1, MOST_THREADS),
            limits: server::Limits::default(),
            servers: OnceCell::new(),
            client: OnceCell::new(),
            inbox: Inbox::new(),
            sent: RefCell::default(),
            is_stopping: Cell::new(false),
        }
    }

    /// For others who have something for the program, such as databases.
    pub fn events(&self) -> ToProgram {
        self.inbox.to_program.clone()
    }

    fn servers(&self) -> io::Result<&Servers> {
        let start = || Servers::start(self.threads, self.limits, &self.inbox.to_program);
        get_or_make(&self.servers, start)
    }

    fn client(&self) -> io::Result<&Caller<client::Order>> {
        get_or_make(&self.client, || {
            let (poll, caller, orders) = ends()?;
            let thread = client::Thread::new(poll, orders, caller.clone(), self.events());
            // Nobody waits for the requests that are still on their way when the program ends.
            start("client", || thread.run())?;
            Ok(caller)
        })
    }

    fn open(&self, server: u64, at: &Listen) -> io::Result<()> {
        let listener = listen_at((plain_host(&at.host), at.port))?;
        listener.set_nonblocking(true)?;
        let mut listener = mio::net::TcpListener::from_std(listener);
        let servers = self.servers()?;
        let token = server::listener_token(server);
        let registry = &servers.registry;
        registry.register(&mut listener, token, Interest::READABLE)?;
        let left = Arc::new(AtomicUsize::new(self.threads));
        // The first thread is told last.
        let mut listener = Some(listener);
        for (number, caller) in servers.together.callers.iter().enumerate().rev() {
            caller.order(server::Order::Listen {
                server,
                listener: listener.take_if(|_| number == 0),
                max_body: at.max_body,
                at_most: Duration::from_micros(at.at_most.max(0) as u64),
                left: Arc::clone(&left),
            });
        }
        Ok(())
    }
}

impl Network for RealNetwork {
    fn listen(&self, server: u64, at: Listen) -> Result<(), String> {
        if self.is_stopping.get() {
            let mut ahead = self.inbox.ahead.borrow_mut();
            ahead.push_back(Event::Stopped(server));
            return Ok(());
        }
        let Listen { host, port, .. } = &at;
        self.open(server, &at).map_err(|error| match error.kind() {
            ErrorKind::AddrInUse => format!("port {port} is in use"),
            ErrorKind::PermissionDenied => format!("this program may not use port {port}"),
            ErrorKind::AddrNotAvailable => format!("`{host}` is not this computer"),
            _ => format!("cannot listen at {host}, port {port}: {error}"),
        })?;
        crate::say(&format!("Listening on http://{host}:{port}"));
        Ok(())
    }

    fn close(&self, server: u64) {
        if let Some(servers) = self.servers.get() {
            servers.order_all(|| server::Order::Close(server));
        }
    }

    fn respond(&self, id: u64, response: Response) {
        if let Some(servers) = self.servers.get() {
            let thread = server::thread_of(id, self.threads);
            servers.together.callers[thread].order(server::Order::Respond(id, response));
        }
    }

    fn send(&self, id: u64, outgoing: Outgoing, _: i64) -> Result<(), SendError> {
        let client = self.client().map_err(|error| {
            let why = format!("this program cannot use the network: {error}");
            SendError::NotSent(why)
        })?;
        let request = &outgoing.request;
        let method = request.method.as_str();
        let start = Start::default();
        self.sent.borrow_mut().insert(id, start.clone());
        client.order(client::Order::Send(Sending {
            id,
            bytes: http1::request(request),
            only_head: method == "HEAD",
            can_repeat: ["GET", "HEAD", "OPTIONS"].contains(&method),
            max_body: outgoing.max_body,
            to: outgoing.to,
            start,
            has_started: false,
            was_seen: false,
        }));
        Ok(())
    }

    fn hang_up(&self, id: u64) -> bool {
        let start = self.sent.borrow_mut().remove(&id);
        let (Some(start), Some(client)) = (start, self.client.get()) else {
            // It has an answer.
            return false;
        };
        let is_unseen = start.take();
        client.order(client::Order::HangUp(id));
        is_unseen
    }

    fn poll(&self, _: i64) -> Option<Event> {
        let next = self.inbox.poll();
        match next {
            Some(Event::Stopped(_)) => self.is_stopping.set(true),
            Some(Event::Answered { id, .. }) => drop(self.sent.borrow_mut().remove(&id)),
            _ => {}
        }
        next
    }

    fn wait(&self, until: Option<i64>, clock: &dyn Clock) -> bool {
        self.inbox.wait(until, clock);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Instant;

    use super::*;
    use crate::RealClock;
    use crate::server::{Limits, thread_of};

    const THREADS: usize = 3;

    /// Each thread gets a connection before one of them gets a second one.
    const SPREAD: Limits = Limits {
        connections: 1_000,
        bytes: 256 << 20,
        few: 1,
    };

    /// So long that only what never happens takes longer.
    const LONG: Duration = Duration::from_secs(20);

    struct Program {
        /// Where to look for a port. Other tests run at the same time, and take any that is free. The system uses those from
        /// 32768 on for connections.
        ports: u16,
        network: RealNetwork,
        clock: RealClock,
    }

    impl Program {
        fn new(ports: u16, limits: Limits) -> Self {
            let network = RealNetwork {
                threads: THREADS,
                limits,
                ..RealNetwork::new(1)
            };
            let clock = RealClock::start();
            Program {
                ports,
                network,
                clock,
            }
        }

        /// Gives the port.
        fn listen(&self, server: u64) -> u16 {
            let is_free = |&port: &u16| {
                let at = Listen {
                    host: "127.0.0.1".to_string(),
                    port,
                    max_body: 1 << 20,
                    at_most: 2 * LONG.as_micros() as i64,
                };
                self.network.open(server, &at).is_ok()
            };
            (self.ports..self.ports + 100).find(is_free).unwrap()
        }

        /// The id of the next request and its URL, if it arrives in time.
        fn next(&self, within: Duration) -> Option<(u64, String)> {
            let until = self.clock.elapsed() + within.as_micros() as i64;
            while self.clock.elapsed() < until {
                match self.network.poll(0) {
                    Some(Event::Arrived { id, request, .. }) => return Some((id, request.url)),
                    Some(event) => panic!("{event:?}"),
                    None => self.network.wait(Some(until), &self.clock),
                };
            }
            None
        }

        fn respond(&self, id: u64, body: Vec<u8>) {
            let response = Response::new(200, Vec::new(), body).unwrap();
            self.network.respond(id, response);
        }

        /// Answers the next request, which has to come from this client.
        fn answer(&self, client: &mut Client) {
            let url = format!("/{}", client.0.local_addr().unwrap().port());
            client.ask(&url, 0);
            let (id, got) = self.next(LONG).unwrap();
            assert_eq!(got, url);
            self.respond(id, url.clone().into_bytes());
            assert_eq!(client.read(), url);
        }

        /// Returns once the threads have as many connections as this.
        fn wait_for(&self, wanted: [usize; THREADS]) {
            let start = Instant::now();
            let together = &self.network.servers.get().unwrap().together;
            while !together.connections().eq(wanted) {
                let now: Vec<_> = together.connections().collect();
                assert!(start.elapsed() < LONG, "{now:?}, not {wanted:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    struct Client(TcpStream);

    impl Client {
        fn new(port: u16) -> Self {
            let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.set_read_timeout(Some(LONG)).unwrap();
            Client(stream)
        }

        fn ask(&mut self, url: &str, body: usize) {
            let head = format!("POST {url} HTTP/1.1\r\nhost: a\r\ncontent-length: {body}\r\n\r\n");
            let request = [head.into_bytes(), vec![b'x'; body]].concat();
            self.0.write_all(&request).unwrap();
        }

        /// The body of the next response.
        fn read(&mut self) -> String {
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                self.0.read_exact(&mut byte).unwrap();
                head.extend(byte);
            }
            let head = String::from_utf8(head).unwrap().to_lowercase();
            let (_, size) = head.split_once("content-length: ").unwrap();
            let size = size.split_once("\r\n").unwrap().0.parse().unwrap();
            let mut body = vec![0; size];
            self.0.read_exact(&mut body).unwrap();
            String::from_utf8(body).unwrap()
        }

        /// Whether the server has not ended the connection, on which nothing arrives.
        fn is_open(&self) -> bool {
            self.0.set_nonblocking(true).unwrap();
            let result = self.0.peek(&mut [0]);
            self.0.set_nonblocking(false).unwrap();
            result.is_err_and(|error| error.kind() == ErrorKind::WouldBlock)
        }

        /// Returns once the server has ended the connection.
        fn end(&mut self) {
            match self.0.read(&mut [0]) {
                Ok(size) => assert_eq!(size, 0),
                Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset),
            }
        }
    }

    #[test]
    fn connections_fill_one_thread_after_the_other() {
        let few = 2;
        let program = Program::new(29_000, Limits { few, ..SPREAD });
        let port = program.listen(1);
        let mut asked = Vec::new();
        let mut ask = |count: usize| {
            let mut threads = Vec::new();
            for _ in 0..count {
                let mut client = Client::new(port);
                let url = format!("/{}", asked.len());
                client.ask(&url, 0);
                let (id, got) = program.next(LONG).unwrap();
                assert_eq!(got, url);
                threads.push(thread_of(id, THREADS));
                asked.push((client, id, url));
            }
            threads
        };
        assert_eq!(ask(8), [0, 0, 1, 1, 2, 2, 0, 1]);
        // Each answer goes to whoever has asked, in any order.
        for (_, id, url) in asked.iter().rev() {
            program.respond(*id, url.clone().into_bytes());
        }
        for (client, _, url) in &mut asked {
            assert_eq!(client.read(), *url);
        }
        // Where some have ended, there is room for others.
        asked.drain(2..5);
        program.wait_for([3, 1, 1]);
        let mut more = [(); 3].map(|()| Client::new(port));
        program.wait_for([3, 3, 2]);
        for client in &mut more {
            program.answer(client);
        }
    }

    /// A thread that waits for room gets it from another one.
    #[test]
    fn all_threads_have_the_same_room() {
        let bytes = 10_000;
        let program = Program::new(29_100, Limits { bytes, ..SPREAD });
        let port = program.listen(1);
        let mut clients = [(); THREADS].map(|()| Client::new(port));
        program.wait_for([1; THREADS]);
        clients[1].ask("/large", 2 * bytes);
        let (large, _) = program.next(LONG).unwrap();
        clients[0].ask("/0", 0);
        clients[2].ask("/2", 0);
        assert_eq!(program.next(Duration::from_millis(300)), None);
        program.respond(large, b"was large".to_vec());
        assert_eq!(clients[1].read(), "was large");
        let mut others = [(); 2].map(|()| program.next(LONG).unwrap());
        others.sort();
        for (id, url) in others {
            assert_eq!(url, format!("/{}", thread_of(id, THREADS)));
            program.respond(id, url.clone().into_bytes());
            assert_eq!(clients[thread_of(id, THREADS)].read(), url);
        }
    }

    /// Whichever thread has it.
    #[test]
    fn whoever_was_idle_for_the_longest_time_has_to_go() {
        let connections = 6;
        let program = Program::new(
            29_200,
            Limits {
                connections,
                ..SPREAD
            },
        );
        let port = program.listen(1);
        // Each is idle later than the one before, as it has asked something after that.
        let clients = (0..connections).map(|_| {
            let mut client = Client::new(port);
            program.answer(&mut client);
            client
        });
        let mut clients: Vec<Client> = clients.collect();
        program.wait_for([2; THREADS]);
        // This one is no longer the first.
        program.answer(&mut clients[0]);
        // Something could still be on its way to the others, so nobody has to go yet.
        clients.push(Client::new(port));
        std::thread::sleep(Duration::from_millis(300));
        assert!(clients.iter().all(Client::is_open));
        clients[1].end();
        // Two at the same moment, so nobody may be chosen twice.
        clients.extend([(); 2].map(|()| Client::new(port)));
        for gone in [2, 3] {
            clients[gone].end();
        }
        let mut left = vec![0, 4, 5];
        left.extend(connections..connections + 3);
        for i in left {
            program.answer(&mut clients[i]);
        }
    }

    #[test]
    fn a_server_that_is_closed_loses_its_connections_in_all_threads() {
        let program = Program::new(29_300, SPREAD);
        let ports = [program.listen(1), program.listen(2)];
        let connect = |port: u16| [(); 4].map(|()| Client::new(port));
        let mut closed = connect(ports[0]);
        program.wait_for([2, 1, 1]);
        let mut others = connect(ports[1]);
        program.wait_for([3, 3, 2]);
        for client in &mut closed[1..] {
            client.ask("/closed", 0);
            program.next(LONG).unwrap();
        }
        program.network.close(1);
        closed.iter_mut().for_each(Client::end);
        program.wait_for([1, 2, 1]);
        for client in &mut others {
            program.answer(client);
        }
        // The next one can have the same port.
        assert!(TcpStream::connect(("127.0.0.1", ports[0])).is_err());
        assert_eq!(program.listen(3), ports[0]);
        program.answer(&mut Client::new(ports[0]));
    }

    /// What has a response gets all of it, and nothing else holds up the end.
    #[test]
    fn the_end_waits_for_the_responses_of_all_threads() {
        let program = Program::new(29_400, SPREAD);
        let port = program.listen(1);
        let mut clients: Vec<Client> = (0..9).map(|_| Client::new(port)).collect();
        program.wait_for([3; THREADS]);
        let (answered, rest) = clients.split_at_mut(3);
        let (unanswered, idle) = rest.split_at_mut(3);
        let ids = [&mut *answered, unanswered].map(|clients| {
            let ids = clients.iter_mut().map(|client| {
                client.ask("/", 0);
                program.next(LONG).unwrap().0
            });
            ids.collect::<Vec<_>>()
        });
        const SIZE: usize = 20_000_000;
        for id in &ids[0] {
            program.respond(*id, vec![b'x'; SIZE]);
        }
        std::thread::scope(|scope| {
            for client in answered {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(100));
                    assert_eq!(client.read().len(), SIZE);
                    client.end();
                });
            }
            for client in unanswered.iter_mut().chain(idle) {
                scope.spawn(|| client.end());
            }
            let together = Arc::clone(&program.network.servers.get().unwrap().together);
            let start = Instant::now();
            drop(program);
            let time = start.elapsed();
            assert!(time > Duration::from_millis(100) && time < LONG, "{time:?}");
            // Each thread has one until it ends. After this, the program would end too, whatever they still do.
            assert_eq!(Arc::strong_count(&together), 1);
        });
    }
}
