//! The network of this computer.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use cns_vm::{Clock, Event, Listen, Network, NoNetwork, Outgoing, Response, SendError};
use mio::{Interest, Poll, Registry, Token, Waker};
use socket2::SockRef;

use crate::client::{self, Sending, Start};
use crate::events::ToProgram;
use crate::{http1, server};

/// Tells a thread that there are orders.
pub const ORDERS: Token = Token(0);

/// How many connections can wait until the thread accepts them, if the system allows
/// that many.
const MAX_WAITING: i32 = 4096;

/// Starts one thread for the servers of a program and one for the requests that it sends,
/// once it needs them.
pub struct RealNetwork {
    server: OnceCell<Link<server::Order>>,
    client: OnceCell<Link<client::Order>>,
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
                self.events.recv_timeout(left).ok()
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

/// How to talk to a thread.
struct Link<Order> {
    thread: JoinHandle<()>,
    orders: Sender<Order>,
    waker: Arc<Waker>,
    registry: Registry,
}

impl<Order: Send + 'static> Link<Order> {
    /// `prepare` gets what the thread needs, and gives what it has to do.
    fn new<Run: FnOnce() + Send + 'static>(
        name: &str,
        prepare: impl FnOnce(Poll, Receiver<Order>, Sender<Order>, Arc<Waker>) -> io::Result<Run>,
    ) -> io::Result<Self> {
        let poll = Poll::new()?;
        let registry = poll.registry().try_clone()?;
        let waker = Arc::new(Waker::new(&registry, ORDERS)?);
        let (orders, for_thread) = mpsc::channel();
        let run = prepare(poll, for_thread, orders.clone(), waker.clone())?;
        let named = std::thread::Builder::new().name(name.to_string());
        let thread = named.spawn(move || {
            // Without it, the program could wait forever.
            if catch_unwind(AssertUnwindSafe(run)).is_err() {
                std::process::abort();
            }
        })?;
        Ok(Link {
            thread,
            orders,
            waker,
            registry,
        })
    }

    fn order(&self, order: Order) {
        // The thread is there until it is told to end.
        let _ = self.orders.send(order);
        self.waker.wake().expect("the thread can be woken");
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
    let files = (0..LOOKUP_FILES).map(|_| UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)));
    let files: Vec<_> = files.collect();
    files.iter().all(Result::is_ok)
}

impl RealNetwork {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        RealNetwork {
            server: OnceCell::new(),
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

    fn server(&self) -> io::Result<&Link<server::Order>> {
        get_or_make(&self.server, || {
            Link::new("server", |poll, orders, _, _| {
                let events = self.events();
                let thread = server::Thread::new(poll, orders, events)?;
                Ok(move || thread.run())
            })
        })
    }

    fn client(&self) -> io::Result<&Link<client::Order>> {
        get_or_make(&self.client, || {
            Link::new("client", |poll, orders, to_self, waker| {
                let events = self.events();
                let thread = client::Thread::new(poll, orders, (to_self, waker), events);
                Ok(move || thread.run())
            })
        })
    }

    fn open(&self, server: u64, at: &Listen) -> io::Result<()> {
        let listener = TcpListener::bind((plain_host(&at.host), at.port))?;
        listener.set_nonblocking(true)?;
        // Without this, there would be 128. If many clients come at once, that is too few,
        // and some would only try again after a second.
        SockRef::from(&listener).listen(MAX_WAITING)?;
        let mut listener = mio::net::TcpListener::from_std(listener);
        let link = self.server()?;
        let token = server::listener_token(server);
        link.registry
            .register(&mut listener, token, Interest::READABLE)?;
        link.order(server::Order::Listen {
            server,
            listener,
            max_body: at.max_body,
            at_most: Duration::from_micros(at.at_most.max(0) as u64),
        });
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
        if let Some(link) = self.server.get() {
            link.order(server::Order::Close(server));
        }
    }

    fn respond(&self, id: u64, response: Response) {
        if let Some(link) = self.server.get() {
            link.order(server::Order::Respond(id, response));
        }
    }

    fn send(&self, id: u64, outgoing: Outgoing, _: i64) -> Result<(), SendError> {
        let link = self.client().map_err(|error| {
            let why = format!("this program cannot use the network: {error}");
            SendError::NotSent(why)
        })?;
        let request = &outgoing.request;
        let method = request.method.as_str();
        let start = Start::default();
        self.sent.borrow_mut().insert(id, start.clone());
        link.order(client::Order::Send(Sending {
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
        let (Some(start), Some(link)) = (start, self.client.get()) else {
            // It has an answer.
            return false;
        };
        let is_unseen = start.take();
        link.order(client::Order::HangUp(id));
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

/// Waits until the last responses are out, but not for long. Nobody waits for the
/// requests that are still on their way.
impl Drop for RealNetwork {
    fn drop(&mut self) {
        if let Some(link) = self.server.take() {
            link.order(server::Order::Finish);
            // If it has failed, the program has ended.
            let _ = link.thread.join();
        }
    }
}
