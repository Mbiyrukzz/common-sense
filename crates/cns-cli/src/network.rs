//! The network of this computer.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use cns_vm::{Address, Clock, Event, Listen, Network, Request, Response, SendError};
use mio::{Interest, Poll, Registry, Waker};
use socket2::SockRef;

use crate::server::{self, Order, Thread};

const NOT_YET: &str = "only simulated runs can send requests yet, see --now in `cns help`";

/// How many connections can wait until the thread accepts them, if the system allows
/// that many.
const MAX_WAITING: i32 = 4096;

/// Starts a thread for it once a program needs one.
#[derive(Default)]
pub struct RealNetwork {
    link: OnceCell<Link>,
}

/// How to talk to the thread.
struct Link {
    thread: Option<JoinHandle<()>>,
    orders: Sender<Order>,
    waker: Arc<Waker>,
    registry: Registry,
    events: Receiver<Event>,
    /// What came while the program was waiting, or without the thread.
    ahead: RefCell<VecDeque<Event>>,
    /// True once a server had to stop. Others would have to do so at once.
    is_stopping: Cell<bool>,
}

impl Link {
    fn new() -> io::Result<Link> {
        let poll = Poll::new()?;
        let registry = poll.registry().try_clone()?;
        let waker = Arc::new(Waker::new(&registry, server::ORDERS)?);
        let (orders, for_thread) = mpsc::channel();
        let (to_program, events) = mpsc::channel();
        let thread = Thread::new(poll, for_thread, to_program)?;
        let named = std::thread::Builder::new().name("network".to_string());
        Ok(Link {
            thread: Some(named.spawn(move || thread.run())?),
            orders,
            waker,
            registry,
            events,
            ahead: RefCell::default(),
            is_stopping: Cell::new(false),
        })
    }

    fn order(&self, order: Order) {
        // The thread only ends when this is dropped.
        let _ = self.orders.send(order);
        self.waker.wake().expect("the thread can be woken");
    }
}

impl RealNetwork {
    fn link(&self) -> io::Result<&Link> {
        if let Some(link) = self.link.get() {
            return Ok(link);
        }
        let link = Link::new()?;
        Ok(self.link.get_or_init(|| link))
    }

    fn open(&self, server: u64, at: &Listen) -> io::Result<()> {
        // For the system, the brackets of an IPv6 address are not a part of it.
        let host = at.host.strip_prefix('[');
        let host = host.and_then(|host| host.strip_suffix(']'));
        let listener = TcpListener::bind((host.unwrap_or(&at.host), at.port))?;
        listener.set_nonblocking(true)?;
        // Without this, there would be 128. If many clients come at once, that is too few,
        // and some would only try again after a second.
        SockRef::from(&listener).listen(MAX_WAITING)?;
        let mut listener = mio::net::TcpListener::from_std(listener);
        let link = self.link()?;
        let token = server::listener_token(server);
        link.registry
            .register(&mut listener, token, Interest::READABLE)?;
        link.order(Order::Listen {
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
        if let Some(link) = self.link.get()
            && link.is_stopping.get()
        {
            link.ahead.borrow_mut().push_back(Event::Stopped(server));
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
        if let Some(link) = self.link.get() {
            link.order(Order::Close(server));
        }
    }

    fn respond(&self, id: u64, response: Response) {
        if let Some(link) = self.link.get() {
            link.order(Order::Respond(id, response));
        }
    }

    fn send(&self, _: u64, _: Address, _: Request, _: i64) -> Result<(), SendError> {
        Err(SendError::NotSent(NOT_YET.to_string()))
    }

    fn hang_up(&self, _: u64) {}

    fn poll(&self, _: i64) -> Option<Event> {
        let link = self.link.get()?;
        let next = link.ahead.borrow_mut().pop_front();
        let next = next.or_else(|| link.events.try_recv().ok());
        if let Some(Event::Stopped(_)) = next {
            link.is_stopping.set(true);
        }
        next
    }

    fn wait(&self, until: Option<i64>, clock: &dyn Clock) -> bool {
        let Some(link) = self.link.get() else {
            return until.map(|time| clock.wait_until(time)).is_some();
        };
        let next = match until {
            None => link
                .events
                .recv()
                .map_err(|_| RecvTimeoutError::Disconnected),
            Some(time) => {
                let left = time.saturating_sub(clock.elapsed()).max(0);
                link.events.recv_timeout(Duration::from_micros(left as u64))
            }
        };
        match next {
            Ok(event) => link.ahead.borrow_mut().push_back(event),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => panic!("the thread for the network has failed"),
        }
        true
    }
}

/// Waits until the last responses are out, but not for long.
impl Drop for Link {
    fn drop(&mut self) {
        self.order(Order::Finish);
        if let Some(thread) = self.thread.take() {
            // If it has failed, it has said so.
            let _ = thread.join();
        }
    }
}
