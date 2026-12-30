//! How the threads for the network, databases and the input tell a program that something has happened.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, Thread};

use cns_vm::Event;

/// Tells a program what has happened.
#[derive(Clone)]
pub struct ToProgram {
    events: Sender<Event>,
    bell: Arc<Bell>,
}

impl ToProgram {
    pub fn new(events: Sender<Event>) -> Self {
        let bell = Arc::default();
        ToProgram { events, bell }
    }

    pub fn tell(&self, event: Event) {
        // The program can be about to end.
        let _ = self.events.send(event);
        self.bell.ring();
    }

    pub fn bell(&self) -> Arc<Bell> {
        Arc::clone(&self.bell)
    }
}

/// If several threads run a program, only one of them at a time can wait for the next event as `Network::wait` does, and it
/// could not do anything else meanwhile. So they look whether this has rung, and one of those that rest is woken by it.
#[derive(Default)]
pub struct Bell {
    has_rung: AtomicBool,
    /// Who is to be woken.
    sleeper: Mutex<Option<Thread>>,
}

impl Bell {
    fn sleeper(&self) -> MutexGuard<'_, Option<Thread>> {
        self.sleeper.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ring(&self) {
        // If it has rung before, somebody was woken, or will look before they rest.
        if !self.has_rung.swap(true, Ordering::AcqRel)
            && let Some(thread) = self.sleeper().take()
        {
            thread.unpark();
        }
    }

    /// Whether something may have happened since somebody last heard it.
    pub fn has_rung(&self) -> bool {
        self.has_rung.load(Ordering::Relaxed)
    }

    /// The same for whoever looks at all events after that.
    pub fn hear(&self) -> bool {
        self.has_rung() && self.has_rung.swap(false, Ordering::AcqRel)
    }

    /// Wakes this thread when it rings. Gives false if it has rung already.
    pub fn watch(&self) -> bool {
        *self.sleeper() = Some(thread::current());
        !self.has_rung()
    }

    /// Wakes nobody any more.
    pub fn leave(&self) {
        *self.sleeper() = None;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// Whoever rests without having heard the bell would rest forever.
    #[test]
    fn nobody_misses_the_bell() {
        const EVENTS: usize = 20_000;
        let (sender, events) = mpsc::channel();
        let to_program = ToProgram::new(sender);
        let bell = to_program.bell();
        thread::scope(|scope| {
            for _ in 0..2 {
                let to_program = to_program.clone();
                scope.spawn(move || {
                    for i in 0..EVENTS {
                        to_program.tell(Event::Elsewhere);
                        if i % 64 == 0 {
                            thread::yield_now();
                        }
                    }
                });
            }
            let mut seen = 0;
            while seen < 2 * EVENTS {
                if bell.hear() {
                    seen += events.try_iter().count();
                } else if bell.watch() {
                    thread::park();
                }
                bell.leave();
            }
        });
        assert!(events.try_recv().is_err());
    }
}
