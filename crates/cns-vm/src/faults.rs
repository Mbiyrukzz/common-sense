//! Requests that go wrong in simulated runs, to see how a program deals with that.

use std::collections::BTreeMap;

use crate::calendar;
use crate::http::path;
use crate::network::Outgoing;
use crate::random::Random;

/// What goes wrong with a request. Times are in microseconds, and come on top of those that
/// each request takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// There is no connection.
    NotSent,
    /// There is one only after this time. If the program gives up before that, nobody has
    /// seen the request.
    SlowStart(i64),
    /// The connection breaks before anybody has seen the request.
    Lost,
    /// The connection breaks, and the request still arrives this much later.
    Orphan(i64),
    /// The request is out, but arrives late. It does so even if the program gives up.
    Late(i64),
    /// The connection breaks before the answer is there.
    NoAnswer,
    /// The answer comes late.
    LateAnswer(i64),
}

impl Fault {
    fn text(self) -> String {
        let time = calendar::duration_text;
        match self {
            Fault::NotSent => "is not sent".to_string(),
            Fault::SlowStart(late) => format!("is sent {} late", time(late)),
            Fault::Lost => "gets lost".to_string(),
            Fault::Orphan(late) => {
                format!("loses its connection, but arrives {} later", time(late))
            }
            Fault::Late(late) => format!("arrives {} late", time(late)),
            Fault::NoAnswer => "arrives, but its answer gets lost".to_string(),
            Fault::LateAnswer(late) => format!("gets its answer {} late", time(late)),
        }
    }
}

/// One of this many requests goes wrong. With more of them, a program that tries again a
/// few times would often be out of luck.
const ONE_IN: u64 = 10;

/// Decides which requests go wrong.
pub struct Faults {
    random: Random,
    /// Those that did, by their id, each with a line about it.
    wrong: BTreeMap<u64, (Fault, String)>,
}

impl Faults {
    pub fn new(seed: u64) -> Self {
        // The order of the tasks comes from the same seed, but should have nothing to do
        // with this.
        let random = Random::new(!seed);
        let wrong = BTreeMap::new();
        Faults { random, wrong }
    }

    /// A line for each request that went wrong, in the order in which they were sent.
    pub fn lines(&self) -> Vec<String> {
        self.wrong.values().map(|(_, line)| line.clone()).collect()
    }

    /// Nobody is where this request was sent to. So nothing went wrong with it, except that
    /// it can have taken longer to find that out.
    pub fn is_for_nobody(&mut self, id: u64) {
        if let Some((fault, _)) = self.wrong.get(&id)
            && !matches!(fault, Fault::SlowStart(_))
        {
            self.wrong.remove(&id);
        }
    }

    /// Whether something goes wrong with this request, and what.
    pub fn pick(&mut self, id: u64, outgoing: &Outgoing, now: i64) -> Option<Fault> {
        if self.random.below(ONE_IN) > 0 {
            return None;
        }
        let late = self.time();
        let fault = match self.random.below(7) {
            0 => Fault::NotSent,
            1 => Fault::SlowStart(late),
            2 => Fault::Lost,
            3 => Fault::Orphan(late),
            4 => Fault::Late(late),
            5 => Fault::NoAnswer,
            _ => Fault::LateAnswer(late),
        };
        let Outgoing { to, request, .. } = outgoing;
        let line = format!(
            "{} {to}{}, sent after {}, {}",
            request.method,
            // What comes after the path can contain passwords.
            path(&request.url),
            calendar::duration_text(now),
            fault.text()
        );
        self.wrong.insert(id, (fault, line));
        Some(fault)
    }

    /// From a millisecond to a minute. Those of a few milliseconds are as likely as those of
    /// many seconds, as programs have limits of all sizes.
    fn time(&mut self) -> i64 {
        let least = 1_000 << self.random.below(16);
        least + self.random.below(least as u64) as i64
    }
}
