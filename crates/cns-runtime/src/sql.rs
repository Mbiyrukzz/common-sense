//! Databases. As in `http.rs`, the functions that use one say whether the current task has to wait.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use cns_system::databases::{SimulatedDatabases, TemporaryFolder};
use cns_system::disk::SimulatedDisk;
use cns_system::files::RealDisk;
use cns_system::network::OnlyEvents;
use cns_system::real_databases::{OpenFiles, OpenServer, RealDatabases, is_database};
use cns_vm::databases::{Cell, no_such_database, outcome};
use cns_vm::requests::Step;
use cns_vm::text::{MakeList, MakeText};
use cns_vm::{Databases, Done, Event, Query, Refused, SqlError, Value, Wants};

use crate::clock::{is_simulated, seed, with_clock};
use crate::files::use_disk;
use crate::objects::{
    Item, Items, Link, List, ListKind, MAX_TEXT, New, NewList, Own, Str, Strs, Text, for_c,
};
use crate::or_stop;
use crate::tasks::with;

unsafe extern "C-unwind" {
    /// How many steps are left of this turn.
    static mut cns_turn: i64;
    /// What C calls for the last reference to a link.
    static mut cns_close_link: Option<unsafe extern "C-unwind" fn(u64)>;
}

thread_local! {
    /// How something else than the network can say that the program should go on.
    static EVENTS: RefCell<Option<Sender<Event>>> = const { RefCell::new(None) };
    /// The files of a simulated run.
    static SIMULATED: RefCell<Option<Rc<SimulatedDisk>>> = const { RefCell::new(None) };
}

/// The network has a place for events.
pub fn use_events(events: Sender<Event>) {
    EVENTS.set(Some(events));
}

unsafe extern "C-unwind" fn close_link(id: u64) {
    with(|tasks| tasks.databases.close(id));
}

fn use_these(databases: Rc<dyn Databases>) {
    with(|tasks| tasks.databases = databases);
    // SAFETY: there is one thread, and the C only reads it when it frees a link.
    unsafe { cns_close_link = Some(close_link) };
}

/// Lets the program use the databases of this computer. If it also uses the network, it needs that
/// first.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_use_databases() {
    use_real(None);
}

/// The same for a program that also uses servers. The others do not have to contain this.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_use_servers() {
    use_real(Some(cns_system::servers::open));
}

fn use_real(open_server: Option<OpenServer>) {
    let events = EVENTS.with_borrow_mut(|events| {
        let without_network = || {
            let network = OnlyEvents::new();
            let events = network.events();
            with(|tasks| tasks.network = Box::new(network));
            events
        };
        events.get_or_insert_with(without_network).clone()
    });
    let files = Rc::<OpenFiles>::default();
    use_these(Rc::new(RealDatabases::new(
        Rc::clone(&files),
        events,
        open_server,
    )));
    use_disk(Rc::new(RealDisk::new(move |path: &str| {
        match files.has(path) {
            true => Err(is_database()),
            false => Ok(()),
        }
    })));
}

fn simulated_disk() -> Rc<SimulatedDisk> {
    SIMULATED.with_borrow_mut(|disk| Rc::clone(disk.get_or_insert_default()))
}

/// The same in a program that watches itself, unless this run is simulated.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate_databases() {
    if !is_simulated() {
        return cns_use_databases();
    }
    simulate();
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate_servers() {
    if !is_simulated() {
        return cns_use_servers();
    }
    simulate();
}

fn simulate() {
    let folder = Rc::new(TemporaryFolder::new(false));
    let disk = simulated_disk();
    use_these(Rc::new(SimulatedDatabases::new(
        seed().unwrap_or(0),
        &disk,
        &folder,
        None,
    )));
}

/// Lets a simulated run of a program that watches itself leave the files on the disk as they are.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate_files() {
    if is_simulated() {
        use_disk(simulated_disk());
    }
}

/// What a value of a query consists of. See `Cell` in `std/sql.cns`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Parts {
    kind: i64,
    int: i64,
    float: f64,
    text: *mut Text,
}

// SAFETY: C has the same types in the same order, and they are numbers and a pointer.
unsafe impl Item for Parts {}

type Cells<'a> = Items<'a, Parts>;

/// The number of an open database or transaction that a program gets.
struct Opened(Option<u64>);

impl Opened {
    /// Makes a link that closes it. If there is no memory for that, this closes it.
    fn link(mut self, links: *const ListKind) -> Own<Link> {
        // SAFETY: C hands over the kind of a link.
        let link = unsafe { Own::new_link(links, self.0) };
        self.0 = None;
        link
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            with(|tasks| tasks.databases.close(id));
        }
    }
}

/// Makes a call to a database, and gives what the program gets to know of it. Gives nothing if the
/// current task has to wait. `start` gets what the clock shows.
fn call(
    start: impl FnOnce(&dyn Databases, i64) -> Result<Done, Refused>,
) -> Option<Result<Done, SqlError>> {
    let result = with_clock(|clock| {
        let now = clock.elapsed();
        with(|tasks| {
            let databases = &*tasks.databases;
            let schedule = &mut tasks.schedule;
            let (tried, result) = match tasks.requests.before_call(now, schedule, databases) {
                Step::Wait(waits) => return Err(waits),
                Step::Start(tried) => (tried, start(databases, clock.now())),
                Step::Done(tried, result) => (tried, result),
            };
            tasks.requests.after_call(tried, result, schedule)
        })
    });
    match result {
        Ok(result) => Some(or_stop(outcome(result))),
        Err(waits) => {
            with(|tasks| tasks.schedule.wait(waits));
            None
        }
    }
}

/// Writes whether something went wrong, and what. Gives the outcome otherwise.
fn give_error(
    result: Result<Done, SqlError>,
    failed: &mut i64,
    variant: &mut i64,
    why: &mut *mut Text,
) -> Option<Done> {
    let error = result.as_ref().err();
    let (kind, text) = error.map_or((0, ""), SqlError::parts);
    *failed = error.is_some().into();
    *variant = kind;
    *why = or_stop(New.copy(text));
    result.ok()
}

/// The same for a call that opens something, which the program gets a link to.
fn give_link(
    result: Result<Done, SqlError>,
    links: *const ListKind,
    failed: &mut i64,
    variant: &mut i64,
    link: &mut *mut Link,
    why: &mut *mut Text,
) {
    let opened = Opened(result.as_ref().ok().and_then(Done::opened));
    *link = opened.link(links).give();
    give_error(result, failed, variant, why);
}

/// The number that a call needs.
fn known(id: Option<u64>) -> Result<u64, SqlError> {
    id.ok_or_else(no_such_database)
}

for_c! {
    fn cns_open_database(
        links: *const ListKind, path: Str, steps: Strs,
        failed: &mut i64, variant: &mut i64, link: &mut *mut Link, why: &mut *mut Text,
    ) -> bool {
        let result = call(|databases, now| {
            let steps: Vec<&str> = steps.iter().collect();
            databases.open(Some(path.str()), &steps, now).map(Done::Opened)
        });
        let Some(result) = result else { return true };
        give_link(result, links, failed, variant, link, why);
        false
    }

    fn cns_connect_database(
        links: *const ListKind, url: Str, steps: Strs,
        failed: &mut i64, variant: &mut i64, link: &mut *mut Link, why: &mut *mut Text,
    ) -> bool {
        let result = call(|databases, now| {
            let steps: Vec<&str> = steps.iter().collect();
            databases.connect(url.str(), &steps, now).map(Done::Opened)
        });
        let Some(result) = result else { return true };
        give_link(result, links, failed, variant, link, why);
        false
    }

    fn cns_open_memory(
        links: *const ListKind, steps: Strs,
        failed: &mut i64, variant: &mut i64, link: &mut *mut Link, why: &mut *mut Text,
    ) -> bool {
        let result = call(|databases, now| {
            let steps: Vec<&str> = steps.iter().collect();
            databases.open(None, &steps, now).map(Done::Opened)
        });
        let Some(result) = result else { return true };
        give_link(result, links, failed, variant, link, why);
        false
    }

    fn cns_ask_database(
        columns: *const ListKind, cells: *const ListKind, links: *const ListKind,
        wants: i64, id: Option<u64>, texts: Strs, values: Cells,
        failed: &mut i64, changed: &mut i64, is_open: &mut bool, variant: &mut i64,
        names: &mut *mut List, rows: &mut *mut List, change: &mut *mut Link, why: &mut *mut Text,
    ) -> bool {
        let result = call(|databases, now| {
            let values = values.slice().iter().map(|value| {
                let Parts { kind, int, float, text } = *value;
                // SAFETY: it is a String, and stays as long as the List does.
                let text = unsafe { Str::new(text) }.str();
                Value::from_cell(Cell { kind, int, float, text })
            });
            let values: Vec<Value> = values.collect();
            let query = Query {
                wants: Wants::from(wants),
                texts: texts.iter().collect(),
                values: &values,
                room: New.left(),
                max_text: MAX_TEXT,
                steps: u64::MAX,
            };
            databases.ask(known(id)?, &query, now).map(Done::Answered)
        });
        let Some(result) = result else { return true };
        let opened = Opened(result.as_ref().ok().and_then(Done::opened));
        *is_open = opened.0.is_some();
        *change = opened.link(links).give();
        let answer = match give_error(result, failed, variant, why) {
            Some(Done::Answered(answer)) => answer,
            _ => Default::default(),
        };
        let nothing = or_stop(Own::text(""));
        // SAFETY: C hands over the kind of such a List.
        let mut list = unsafe { Own::new_list(cells) };
        for value in &answer.values {
            let Cell { kind, int, float, text } = value.cell();
            let added = list.add(|| {
                let text = match text {
                    Some(text) => New.copy(&text)?,
                    None => nothing.share(),
                };
                Ok(Parts { kind, int, float, text })
            });
            or_stop(added);
        }
        *rows = list.give();
        *names = or_stop(NewList(columns).list(answer.columns.iter()));
        *changed = i64::try_from(answer.changed).unwrap_or(i64::MAX);
        // The turn can be over because of that.
        let steps = i64::try_from(answer.steps).unwrap_or(i64::MAX);
        // SAFETY: there is one thread, and the C does not change it as long as this runs.
        unsafe { cns_turn = cns_turn.saturating_sub(steps).max(0) };
        false
    }

    fn cns_begin_transaction(
        links: *const ListKind, id: Option<u64>,
        failed: &mut i64, variant: &mut i64, link: &mut *mut Link, why: &mut *mut Text,
    ) -> bool {
        let result = call(|databases, _| databases.begin(known(id)?).map(Done::Opened));
        let Some(result) = result else { return true };
        give_link(result, links, failed, variant, link, why);
        false
    }

    fn cns_commit_transaction(
        id: Option<u64>, failed: &mut i64, changed: &mut i64, why: &mut *mut Text,
    ) -> bool {
        let result = call(|databases, _| databases.commit(known(id)?).map(Done::Committed));
        let Some(result) = result else { return true };
        if let Some(Done::Committed(count)) = give_error(result, failed, changed, why) {
            *changed = i64::try_from(count).unwrap_or(i64::MAX);
        }
        false
    }

    fn cns_fail_transaction(id: Option<u64>, why: Str) -> bool {
        if let Some(id) = id {
            let why = SqlError::Failed(why.str().to_string());
            with(|tasks| tasks.databases.fail(id, why));
        }
        false
    }
}
