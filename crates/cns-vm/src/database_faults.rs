//! Calls to databases that go wrong in simulated runs, to see how a program deals with that.
//!
//! This is between a program and its databases, so it does not matter which ones these are. A change can
//! have happened although the program does not know it, and it can also still come later. What the
//! program is told is always true.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use crate::calendar;
use crate::clock::Clock;
use crate::databases::{Answer, Databases, Done, Query, Refused, SqlError, Value, Wants};
use crate::faults::{Fault, Line, some_time};
use crate::random::Random;

type Result<T> = std::result::Result<T, Refused>;

/// One of this many calls goes wrong. A transaction consists of several, and most of them should
/// still work.
const ONE_IN: u64 = 20;

/// Something is late by at most about 8 seconds. So a transaction that is late does not hold up others
/// for so long that they have to give up.
const SIZES: u64 = 13;

/// How long a change that comes late waits for others, in microseconds. As with all other calls,
/// nothing has happened after that.
const IN_LINE: i64 = 10_000_000;

/// How much of a query is shown.
const SHOWN: usize = 60;

/// Databases of which some calls go wrong. Opening one always works, as a test can do nothing without it.
pub struct DatabasesWithFaults {
    databases: Rc<dyn Databases>,
    clock: Rc<dyn Clock>,
    state: RefCell<State>,
}

struct State {
    random: Random,
    /// What comes of the next call, if this is decided already. A call that has to wait for others is
    /// made again, but only counts once.
    next: Option<Option<Pick>>,
    /// A line for each call that went wrong.
    wrong: Vec<Line>,
    transactions: BTreeMap<u64, Transaction>,
    /// The changes that arrive later.
    late: Vec<Late>,
    /// The databases and transactions that the program no longer has, but that one of these needs.
    left: BTreeSet<u64>,
    /// The answers that arrive later, by the number of the call, and when they do.
    answers: BTreeMap<u64, (i64, Result<Done>)>,
    /// How many of these there were so far.
    count: u64,
}

/// Something goes wrong with a call. What this is depends on the call.
#[derive(Clone, Copy)]
struct Pick {
    number: u64,
    late: i64,
}

struct Transaction {
    /// There was an error, which it gives from now on.
    has_failed: bool,
    /// The query that has started it, if the program did not do so itself.
    query: Option<String>,
}

/// A change that arrives although the program has lost its connection.
struct Late {
    time: i64,
    what: Change,
    /// If it has to wait for others: how many transactions were over then, and when it gives up.
    waits: Option<(u64, i64)>,
}

enum Change {
    Query(u64, OwnQuery),
    Commit(u64),
}

/// A query that is still there after its call.
struct OwnQuery {
    texts: Vec<String>,
    values: Vec<Value>,
    room: usize,
    max_text: usize,
    steps: u64,
}

/// A call that can go wrong.
enum Call<'a> {
    Begin(u64),
    /// With the time that the clock shows.
    Ask(u64, &'a Query<'a>, i64),
    Commit(u64),
}

impl Change {
    /// What it needs.
    fn id(&self) -> u64 {
        match self {
            Change::Query(id, _) | Change::Commit(id) => *id,
        }
    }
}

impl OwnQuery {
    fn new(query: &Query) -> Self {
        OwnQuery {
            texts: query.texts.iter().map(|text| text.to_string()).collect(),
            values: query.values.to_vec(),
            room: query.room,
            max_text: query.max_text,
            steps: query.steps,
        }
    }

    fn query(&self) -> Query<'_> {
        Query {
            wants: Wants::Nothing,
            texts: self.texts.iter().map(String::as_str).collect(),
            values: &self.values,
            room: self.room,
            max_text: self.max_text,
            steps: self.steps,
        }
    }
}

/// The text of a query on one line, without its values.
fn shown(query: &Query) -> String {
    let text = query.texts.join("?");
    let words: Vec<&str> = text.split_whitespace().collect();
    let text = words.join(" ");
    match text.char_indices().nth(SHOWN) {
        Some((end, _)) => format!("`{} ...`", text[..end].trim_end()),
        None => format!("`{text}`"),
    }
}

/// What the program is told if it never gets the real answer.
fn error(fault: Fault) -> SqlError {
    match fault {
        Fault::Again => SqlError::Again(
            "somebody else changes the same, which is a simulated fault".to_string(),
        ),
        Fault::NotSent => {
            SqlError::NotSent("there is no connection, which is a simulated fault".to_string())
        }
        _ => SqlError::NoAnswer("the connection broke, which is a simulated fault".to_string()),
    }
}

impl Late {
    /// When to look at it again, if so many transactions are over now.
    fn next(&self, over: u64) -> i64 {
        match self.waits {
            Some((seen, until)) if seen == over => until,
            _ => self.time,
        }
    }
}

impl State {
    /// Whether this is for a transaction that only gives its error again.
    fn has_failed(&self, call: &Call) -> bool {
        let (Call::Begin(id) | Call::Ask(id, ..) | Call::Commit(id)) = call;
        self.transactions.get(id).is_some_and(|it| it.has_failed)
    }

    /// Whether something goes wrong with this call, and what.
    fn pick(&mut self, call: &Call) -> Option<Fault> {
        let is_transaction = |id: &u64| self.transactions.contains_key(id);
        let can_change = match call {
            Call::Begin(_) => false,
            // What a transaction does only stays after the commit, and there is none without a connection.
            Call::Ask(id, query, _) => query.wants == Wants::Nothing && !is_transaction(id),
            Call::Commit(_) => true,
        };
        let random = &mut self.random;
        let next = self.next.get_or_insert_with(|| {
            (random.below(ONE_IN) == 0).then(|| Pick {
                number: random.number(),
                late: some_time(random, SIZES),
            })
        });
        let Pick { number, late } = (*next)?;
        let all = [
            Fault::NotSent,
            Fault::Again,
            Fault::LateAnswer(late),
            // From here on, the program cannot know what has happened.
            Fault::Lost,
            Fault::Orphan(late),
            Fault::NoAnswer,
        ];
        let possible = if can_change { &all[..] } else { &all[..3] };
        Some(possible[(number % possible.len() as u64) as usize])
    }

    /// The call does not have to wait, so the next one is another.
    fn count(&mut self, call: &Call, fault: Option<Fault>, now: i64) {
        self.next = None;
        let Some(fault) = fault else { return };
        let about = match call {
            Call::Begin(_) => "`begin`".to_string(),
            Call::Ask(_, query, _) => shown(query),
            Call::Commit(id) => match self.transactions.get(id).and_then(|it| it.query.as_ref()) {
                Some(query) => format!("the commit of {query}"),
                None => "`commit`".to_string(),
            },
        };
        let time = calendar::duration_text(now);
        let line = format!("{about}, sent after {time}, {}", fault.text());
        self.wrong.push((now, line));
    }

    fn is_needed(&self, id: u64) -> bool {
        self.late.iter().any(|late| late.what.id() == id)
    }
}

impl DatabasesWithFaults {
    /// The same calls go wrong for the same seed.
    pub fn new(seed: u64, databases: Rc<dyn Databases>, clock: Rc<dyn Clock>) -> Self {
        // This has nothing to do with the order of the tasks, nor with the requests that go wrong.
        let random = Random::new(Random::new(!seed).number());
        DatabasesWithFaults {
            databases,
            clock,
            state: RefCell::new(State {
                random,
                next: None,
                wrong: Vec::new(),
                transactions: BTreeMap::new(),
                late: Vec::new(),
                left: BTreeSet::new(),
                answers: BTreeMap::new(),
                count: 0,
            }),
        }
    }

    /// A line for each call that went wrong.
    pub fn faults(&self) -> Vec<Line> {
        self.state.borrow().wrong.clone()
    }

    fn call(&self, call: Call) -> Result<Done> {
        if self.state.borrow().has_failed(&call) {
            return self.carry_out(&call);
        }
        let now = self.clock.elapsed();
        let fault = self.state.borrow_mut().pick(&call);
        let error = match fault {
            None | Some(Fault::LateAnswer(_) | Fault::NoAnswer) => {
                let result = self.carry_out(&call);
                if let Err(Refused::Busy) = result {
                    return result;
                }
                let mut state = self.state.borrow_mut();
                // These stop the program.
                let is_fatal = matches!(result, Err(Refused::NoRoom | Refused::NoSteps));
                let fault = fault.filter(|_| !is_fatal);
                state.count(&call, fault, now);
                match fault {
                    Some(Fault::LateAnswer(late)) => {
                        let id = state.count;
                        state.count += 1;
                        let time = now.saturating_add(late);
                        state.answers.insert(id, (time, result));
                        return Err(Refused::Later(id));
                    }
                    Some(fault) => error(fault),
                    None => return result,
                }
            }
            Some(fault) => {
                let mut state = self.state.borrow_mut();
                state.count(&call, Some(fault), now);
                if let Fault::Orphan(late) = fault {
                    let what = match &call {
                        Call::Ask(id, query, _) => Change::Query(*id, OwnQuery::new(query)),
                        Call::Commit(id) | Call::Begin(id) => Change::Commit(*id),
                    };
                    state.late.push(Late {
                        time: now.saturating_add(late),
                        what,
                        waits: None,
                    });
                    return Err(error(fault).into());
                }
                error(fault)
            }
        };
        // Does nothing if this is not a transaction, or if it is over.
        if let Call::Ask(id, ..) | Call::Commit(id) = call {
            self.fail(id, error.clone());
        }
        Err(error.into())
    }

    /// Lets the database do it.
    fn carry_out(&self, call: &Call) -> Result<Done> {
        let databases = &self.databases;
        let result = match call {
            Call::Begin(id) => databases.begin(*id).map(Done::Opened),
            Call::Ask(id, query, now) => databases.ask(*id, query, *now).map(Done::Answered),
            Call::Commit(id) => databases.commit(*id).map(Done::Committed),
        };
        let transactions = &mut self.state.borrow_mut().transactions;
        match &result {
            Ok(done) => {
                if let Some(id) = done.opened() {
                    let query = match call {
                        Call::Ask(_, query, _) => Some(shown(query)),
                        _ => None,
                    };
                    let has_failed = false;
                    transactions.insert(id, Transaction { has_failed, query });
                }
            }
            Err(Refused::Error(_)) => {
                if let Call::Ask(id, ..) | Call::Commit(id) = call
                    && let Some(transaction) = transactions.get_mut(id)
                {
                    transaction.has_failed = true;
                }
            }
            Err(_) => {}
        }
        result
    }

    /// Carries out a change that arrives now. Gives false if it has to wait for others.
    fn arrive(&self, what: &Change) -> bool {
        let result = match what {
            Change::Query(id, query) => {
                let answer = self.databases.ask(*id, &query.query(), self.clock.now());
                answer.map(Done::Answered)
            }
            Change::Commit(id) => self.databases.commit(*id).map(Done::Committed),
        };
        // Nobody is told what came of it.
        !matches!(result, Err(Refused::Busy))
    }
}

impl Databases for DatabasesWithFaults {
    fn open(&self, path: Option<&str>, steps: &[&str], now: i64) -> Result<u64> {
        self.databases.open(path, steps, now)
    }

    fn connect(&self, url: &str, steps: &[&str], now: i64) -> Result<u64> {
        self.databases.connect(url, steps, now)
    }

    fn ask(&self, id: u64, query: &Query, now: i64) -> Result<Answer> {
        match self.call(Call::Ask(id, query, now))? {
            Done::Answered(answer) => Ok(answer),
            _ => unreachable!("a query gives an answer"),
        }
    }

    fn begin(&self, id: u64) -> Result<u64> {
        match self.call(Call::Begin(id))? {
            Done::Opened(id) => Ok(id),
            _ => unreachable!("this starts a transaction"),
        }
    }

    fn commit(&self, id: u64) -> Result<u64> {
        match self.call(Call::Commit(id))? {
            Done::Committed(changed) => Ok(changed),
            _ => unreachable!("this ends a transaction"),
        }
    }

    fn fail(&self, id: u64, why: SqlError) {
        if let Some(transaction) = self.state.borrow_mut().transactions.get_mut(&id) {
            transaction.has_failed = true;
            self.databases.fail(id, why);
        }
    }

    fn close(&self, id: u64) {
        let mut state = self.state.borrow_mut();
        if state.is_needed(id) {
            state.left.insert(id);
            return;
        }
        state.transactions.remove(&id);
        self.databases.close(id);
    }

    fn count_over(&self) -> u64 {
        self.databases.count_over()
    }

    fn poll(&self) -> Option<(u64, Result<Done>)> {
        let mut state = self.state.borrow_mut();
        let now = self.clock.elapsed();
        let first = state.answers.iter().map(|(id, (time, _))| (*time, *id));
        let (_, id) = first.min().filter(|(time, _)| *time <= now)?;
        let (_, result) = state.answers.remove(&id)?;
        Some((id, result))
    }

    fn forget(&self, id: u64) {
        let answer = self.state.borrow_mut().answers.remove(&id);
        if let Some((_, Ok(done))) = answer
            && let Some(id) = done.opened()
        {
            self.close(id);
        }
    }

    fn next_event(&self) -> Option<i64> {
        let state = self.state.borrow();
        if state.late.is_empty() && state.answers.is_empty() {
            return None;
        }
        let over = self.databases.count_over();
        let late = state.late.iter().map(|late| late.next(over));
        late.chain(state.answers.values().map(|(time, _)| *time))
            .min()
    }

    fn go_on(&self, now: i64) {
        loop {
            let over = self.databases.count_over();
            let mut state = self.state.borrow_mut();
            let times = state.late.iter().enumerate();
            let first = times.map(|(at, late)| (late.next(over), at)).min();
            let Some((_, at)) = first.filter(|(time, _)| *time <= now) else {
                return;
            };
            let mut late = state.late.remove(at);
            // While this happens, it is not needed for anything else.
            drop(state);
            let until = late
                .waits
                .map_or(now.saturating_add(IN_LINE), |(_, until)| until);
            let is_done = self.arrive(&late.what) || until <= now;
            let id = late.what.id();
            let mut state = self.state.borrow_mut();
            if !is_done {
                late.waits = Some((over, until));
                state.late.insert(at, late);
            } else if !state.is_needed(id) && state.left.remove(&id) {
                drop(state);
                self.close(id);
            }
        }
    }

    fn delay(&self) -> i64 {
        self.databases.delay()
    }
}

impl Drop for DatabasesWithFaults {
    fn drop(&mut self) {
        // What is on its way arrives also if the program is over. It could change a file.
        self.go_on(i64::MAX);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::clock::SimulatedClock;

    /// Notes what it is asked for. Everything works, unless it is busy.
    #[derive(Default)]
    struct Notes {
        all: RefCell<Vec<String>>,
        is_busy: Cell<bool>,
        over: Cell<u64>,
    }

    impl Notes {
        fn note(&self, what: String) -> Result<u64> {
            self.all.borrow_mut().push(what);
            match self.is_busy.get() {
                true => Err(Refused::Busy),
                false => Ok(7),
            }
        }

        fn take(&self) -> String {
            self.all.take().join(", ")
        }
    }

    impl Databases for Notes {
        fn open(&self, _: Option<&str>, _: &[&str], _: i64) -> Result<u64> {
            Ok(1)
        }

        fn connect(&self, _: &str, _: &[&str], _: i64) -> Result<u64> {
            Ok(1)
        }

        fn ask(&self, id: u64, query: &Query, now: i64) -> Result<Answer> {
            let text = query.texts.join("?");
            self.note(format!("{text} in {id} at {now}"))?;
            Ok(Answer::default())
        }

        fn begin(&self, id: u64) -> Result<u64> {
            self.note(format!("begin in {id}"))
        }

        fn commit(&self, id: u64) -> Result<u64> {
            self.note(format!("commit {id}"))
        }

        fn fail(&self, id: u64, _: SqlError) {
            self.all.borrow_mut().push(format!("fail {id}"));
        }

        fn close(&self, id: u64) {
            self.all.borrow_mut().push(format!("close {id}"));
        }

        fn count_over(&self) -> u64 {
            self.over.get()
        }
    }

    struct Test {
        notes: Rc<Notes>,
        clock: Rc<SimulatedClock>,
        faulty: DatabasesWithFaults,
    }

    impl Test {
        fn new() -> Self {
            let notes = Rc::<Notes>::default();
            // The time that the clock shows is not the one since the start.
            let clock = Rc::new(SimulatedClock::new(1_000_000));
            let faulty = DatabasesWithFaults::new(
                1,
                Rc::<Notes>::clone(&notes),
                Rc::<SimulatedClock>::clone(&clock),
            );
            let test = Test {
                notes,
                clock,
                faulty,
            };
            test.next(None);
            test
        }

        /// Decides what comes of the next call. The number is that of a fault in `State::pick`.
        fn next(&self, number: Option<u64>) {
            let pick = number.map(|number| Pick {
                number,
                late: 5_000,
            });
            self.faulty.state.borrow_mut().next = Some(pick);
        }

        /// Lets the time go on until then, as the VM does.
        fn go_on(&self, time: i64) {
            self.clock.wait_until(time);
            self.faulty.go_on(time);
        }

        /// Changes something, and gives what came of it.
        fn run(&self, id: u64) -> String {
            let query = Query {
                wants: Wants::Nothing,
                texts: vec!["add  ", "\n  now"],
                values: &[Value::Int(5)],
                room: 1_000,
                max_text: 1_000,
                steps: 1_000,
            };
            text(self.faulty.ask(id, &query, self.clock.now()))
        }
    }

    fn text<T>(result: Result<T>) -> String {
        match result {
            Ok(_) => "Ok".to_string(),
            Err(Refused::Error(SqlError::NoAnswer(_))) => "NoAnswer".to_string(),
            Err(other) => format!("{other:?}"),
        }
    }

    #[test]
    fn the_database_only_does_what_has_happened() {
        // What the program is told, what the database does at once, and what it has done in the end.
        let all = [
            ("NotSent", false, false),
            ("Again", false, false),
            ("Later", true, true),
            ("NoAnswer", false, false),
            ("NoAnswer", false, true),
            ("NoAnswer", true, true),
        ];
        for (number, (told, at_once, in_the_end)) in all.into_iter().enumerate() {
            let test = Test::new();
            test.next(Some(number as u64));
            let result = test.run(1);
            assert!(result.contains(told), "{number}: {result}");
            let is_done = test.notes.take().contains("add");
            assert_eq!(is_done, at_once, "{number}");
            test.go_on(5_000);
            let is_done = is_done || test.notes.take().contains("add");
            assert_eq!(is_done, in_the_end, "{number}");
        }
    }

    #[test]
    fn a_call_that_waits_only_counts_once() {
        let test = Test::new();
        test.next(Some(5));
        test.notes.is_busy.set(true);
        for _ in 0..3 {
            assert_eq!(test.run(1), "Busy");
        }
        assert_eq!(test.faulty.faults(), []);
        test.notes.is_busy.set(false);
        test.clock.wait_until(2_000);
        assert_eq!(test.run(1), "NoAnswer");
        let line = "`add ? now`, sent after 0.002s, arrives, but its answer gets lost";
        assert_eq!(test.faulty.faults(), [(2_000, line.to_string())]);
    }

    #[test]
    fn a_late_change_waits_for_others_and_keeps_its_database() {
        for gives_up in [false, true] {
            let test = Test::new();
            test.next(Some(4));
            assert_eq!(test.run(1), "NoAnswer");
            // The program no longer needs it.
            test.faulty.close(1);
            assert_eq!(test.notes.take(), "");
            assert_eq!(test.faulty.next_event(), Some(5_000));
            test.go_on(4_999);
            assert_eq!(test.notes.take(), "");

            test.notes.is_busy.set(true);
            test.go_on(5_000);
            let asked = "add  ?\n  now in 1 at 1005000";
            assert_eq!(test.notes.take(), asked);
            // As long as no transaction is over, there is no point in trying.
            test.go_on(6_000);
            assert_eq!(test.notes.take(), "");
            assert_eq!(test.faulty.next_event(), Some(5_000 + IN_LINE));
            test.notes.over.set(1);
            assert!(test.faulty.next_event() <= Some(6_000));
            test.go_on(6_000);
            assert_eq!(test.notes.take(), asked.replace("1005000", "1006000"));
            assert_eq!(test.faulty.next_event(), Some(5_000 + IN_LINE));

            if gives_up {
                test.go_on(5_000 + IN_LINE);
            } else {
                test.notes.is_busy.set(false);
                test.notes.over.set(2);
                test.go_on(7_000);
            }
            let asked = test.notes.take();
            assert!(asked.ends_with(", close 1"), "{asked}");
            assert_eq!(asked.matches("add").count(), 1, "{asked}");
            assert_eq!(test.faulty.next_event(), None);
        }
    }

    #[test]
    fn a_late_commit_keeps_its_transaction() {
        let test = Test::new();
        let id = test.faulty.begin(1).unwrap();
        test.next(Some(4));
        assert_eq!(text(test.faulty.commit(id)), "NoAnswer");
        test.faulty.close(id);
        assert_eq!(test.notes.take(), "begin in 1");
        test.go_on(5_000);
        assert_eq!(test.notes.take(), "commit 7, close 7");
        // At the end of the program, everything arrives.
        test.next(None);
        let id = test.faulty.begin(1).unwrap();
        test.next(Some(4));
        assert_eq!(text(test.faulty.commit(id)), "NoAnswer");
        test.faulty.close(id);
        let Test { notes, faulty, .. } = test;
        drop(faulty);
        assert_eq!(notes.take(), "begin in 1, commit 7, close 7");
    }

    #[test]
    fn an_answer_that_nobody_waits_for_leaves_no_transaction() {
        let test = Test::new();
        test.next(Some(2));
        let Err(Refused::Later(call)) = test.faulty.begin(1) else {
            panic!("it takes a while");
        };
        assert_eq!(test.faulty.next_event(), Some(5_000));
        assert!(test.faulty.poll().is_none());
        test.faulty.forget(call);
        assert_eq!(test.notes.take(), "begin in 1, close 7");
        assert_eq!(test.faulty.next_event(), None);

        test.next(Some(2));
        let Err(Refused::Later(call)) = test.faulty.begin(1) else {
            panic!("it takes a while");
        };
        test.go_on(5_000);
        let (id, result) = test.faulty.poll().unwrap();
        assert_eq!(id, call);
        assert!(matches!(result, Ok(Done::Opened(7))));
        assert!(test.faulty.poll().is_none());
    }

    #[test]
    fn a_failed_transaction_only_gives_its_error() {
        let test = Test::new();
        let id = test.faulty.begin(1).unwrap();
        test.next(Some(0));
        assert!(test.run(id).contains("NotSent"));
        assert_eq!(test.notes.take(), "begin in 1, fail 7");
        // From now on, the database answers. What was decided is for another call.
        test.next(Some(5));
        assert_eq!(test.run(id), "Ok");
        assert_eq!(text(test.faulty.commit(id)), "Ok");
        test.faulty.close(id);
        assert_eq!(test.run(1), "NoAnswer");
        assert_eq!(test.faulty.faults().len(), 2);
    }

    #[test]
    fn all_faults_happen_equally_often() {
        let test = Test::new();
        let mut counts = BTreeMap::<String, usize>::new();
        for _ in 0..60_000 {
            // Not decided yet.
            test.run(1);
        }
        for (_, line) in test.faulty.faults() {
            let (_, what) = line.split_once("s, ").unwrap();
            let what: String = what.chars().filter(|c| !c.is_ascii_digit()).collect();
            // Those with a time have it in several units.
            let what = what.split(['.', ' ']).filter(|word| word.len() > 1);
            *counts
                .entry(what.collect::<Vec<_>>().join(" "))
                .or_default() += 1;
        }
        assert_eq!(counts.len(), 6, "{counts:?}");
        for count in counts.values() {
            assert!((400..600).contains(count), "{counts:?}");
        }
    }
}
