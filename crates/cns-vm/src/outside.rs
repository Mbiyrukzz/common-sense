//! The functions of the VM that use the network and databases, or read what somebody types. What
//! happens there is up to [`Requests`](crate::requests::Requests). This gets the arguments out of the
//! registers, and makes objects of what comes back.

use std::rc::Rc;

use cns_bytecode::{ArgsIdx, Effect, Files, Native};

use crate::bytes::MakeBytes;
use crate::databases::{
    Cell, Done, Link, Query, Refused, SqlError, Value, Wants, no_such_database, outcome,
};
use crate::devices::{Access, Moment};
use crate::heap::{Blob, Charge, List, Meter, Object, Slot, Text, object};
use crate::http::{Headers, Request, Response};
use crate::native::{Registers, Room};
use crate::requests::{Links, Memory, NewServer, Step, answer_parts, size};
use crate::schedule::{TaskId, Waits};
use crate::tasks::At;
use crate::text::{MakeList, MakeText};
use crate::word::Word;
use crate::{Exit, Host, TrapKind, Vm};

type Result<T> = std::result::Result<T, TrapKind>;

impl Memory for Rc<Meter> {
    type Charge = Charge;

    fn hold(&self, bytes: usize) -> Result<Charge> {
        Charge::new(bytes, self)
    }
}

/// The Strings in a list.
fn strings(slot: &Slot) -> impl Iterator<Item = &str> {
    let texts = object(slot).objects().iter();
    texts.map(|text| object(text).str())
}

fn headers(slot: &Slot) -> Headers {
    let (pairs, _) = object(slot).objects().as_chunks();
    let text = |slot| object(slot).str().to_string();
    let pairs = pairs.iter();
    pairs
        .map(|[name, value]| (text(name), text(value)))
        .collect()
}

/// Text from outside, which belongs to the program from now on.
fn text(text: String, meter: &Rc<Meter>) -> Result<Slot> {
    Ok(Object::Text(Text::new(text, meter)?).into())
}

/// The same for a body, which is a String, or Bytes if it is no text.
fn body(body: Vec<u8>, meter: &Rc<Meter>) -> Result<[Slot; 2]> {
    let (body, bytes) = match String::from_utf8(body) {
        Ok(body) => (body, Vec::new()),
        Err(error) => (String::new(), error.into_bytes()),
    };
    let bytes = Object::Bytes(Blob::new(bytes, meter)?);
    Ok([text(body, meter)?, bytes.into()])
}

/// The other way round. A program sets only one of them, and otherwise the text counts.
fn given_body<'a>(regs: &'a Registers, text: usize, bytes: usize) -> &'a [u8] {
    match regs.bytes(text) {
        [] => regs.bytes(bytes),
        text => text,
    }
}

fn pairs(headers: Headers, meter: &Rc<Meter>) -> Result<Slot> {
    let width = Files {
        words: 0,
        objects: 2,
    };
    let mut list = List::new(width, meter)?;
    for (name, value) in headers {
        list.push_objects([text(name, meter)?, text(value, meter)?])?;
    }
    Ok(Object::List(list).into())
}

/// Whether a function without effects is one of those here.
#[inline]
pub fn is_there(func: Native) -> bool {
    use Native::*;
    matches!(
        func,
        ReadLine
            | Exit
            | ExitWithError
            | WaitForLine
            | Halt
            | NextAccess
            | RaiseLine
            | SetPrinter
            | GetPrinter
    )
}

impl<'m> Vm<'m, '_> {
    /// Runs one of the native functions that use the network, a database or a device, read a line, or say how
    /// the program ends.
    pub fn outside(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        match func.effects() {
            [] => self.with_whoever_runs_it(func, args, results, at),
            [Effect::Raw] => self.port(func, args, results, at),
            [Effect::Network] => self.network(func, args, results, at),
            _ => self.databases(func, args, results, at),
        }
    }

    fn with_whoever_runs_it(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        let room = Room::new(&self.meter, &self.memory, self.limits, &self.host);
        let (words, objects) = self.stack.window(*at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        match func {
            Native::ReadLine => {
                let schedule = &mut self.tasks.schedule;
                match self.requests.line(&room, schedule, self.host.input) {
                    Ok(line) => regs.give_text(line?, &room)?,
                    Err(waits) => return self.wait(waits, at),
                }
            }
            Native::Exit => self.exit = Exit::with(regs.int(0))?,
            Native::ExitWithError => self.exit = Exit::Error(regs.str(0).to_string()),
            Native::WaitForLine => {
                let schedule = &mut self.tasks.schedule;
                let lines = &self.devices.lines;
                match self.requests.wait_for_line(regs.int(0), schedule, lines) {
                    Ok(result) => result?,
                    Err(waits) => return self.wait(waits, at),
                }
            }
            Native::RaiseLine => self.devices.raise(regs.int(0))?,
            Native::NextAccess => return self.next_access(args, results, at),
            Native::Halt => {
                self.exit = Exit::default();
                self.is_halted = true;
            }
            Native::SetPrinter => self.printer = Some(regs.int(0)),
            Native::GetPrinter => regs.give_option(self.printer.map(|show| [show]), 0)?,
            _ => unreachable!("only for functions without effects"),
        }
        Ok(())
    }

    /// Uses a port. The device is another task, so this one waits for it.
    fn port(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        use Native::{ReadPort, ReadPort16, ReadPort32};
        let (words, objects) = self.stack.window(*at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        let port = regs.int(0);
        // Only as many bits arrive as were asked for.
        let bits = match func {
            ReadPort => 0xFF,
            ReadPort16 => 0xFFFF,
            _ => 0xFFFF_FFFF,
        };
        let access = match func {
            ReadPort | ReadPort16 | ReadPort32 => Access::Read { port },
            _ => {
                let value = regs.int(1);
                Access::Write { port, value }
            }
        };
        let schedule = &mut self.tasks.schedule;
        match (self.devices.access(access, self.budget, schedule), access) {
            (Some(answer), Access::Read { .. }) => regs.give_all([answer & bits], []),
            (Some(_), Access::Write { .. }) => {}
            (None, _) => return self.wait(Waits::ForDevice, at),
        }
        Ok(())
    }

    /// Runs `next_access` of the device. If that has to wait, it runs again.
    fn next_access(&mut self, args: ArgsIdx, results: ArgsIdx, at: &mut At<'m>) -> Result<()> {
        let (words, objects) = self.stack.window(*at);
        let mut regs = Registers::new(Native::NextAccess, args, results, at.func, words, objects);
        let (schedule, devices) = (&mut self.tasks.schedule, &mut self.devices);
        if !devices.enter(schedule) {
            return Err(TrapKind::SecondDevice);
        }
        devices.answer(regs.int(0), schedule);
        if let Some(access) = devices.next(schedule) {
            regs.give_all(access, []);
            // Nobody else has a turn before the answer.
            self.budget += std::mem::take(&mut self.later);
            return Ok(());
        }
        let is_alone = !self.requests.need_network() && self.host.databases.next_event().is_none();
        let now = self.host.clock.elapsed();
        match devices.moment(now, is_alone, schedule) {
            Moment::Now => {
                regs.give_all([0; 3], []);
                Ok(())
            }
            Moment::Later => self.wait(Waits::ForDevice, at),
            Moment::AfterOthers => self.spent(1, at),
        }
    }

    fn network(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        let network = self.host.network;
        let now = self.host.clock.elapsed();
        let room = Room::new(&self.meter, &self.memory, self.limits, &self.host);
        let (words, objects) = self.stack.window(*at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        let (schedule, requests) = (&mut self.tasks.schedule, &mut self.requests);
        match func {
            Native::Listen => {
                let server = NewServer {
                    host: regs.str(3),
                    port: regs.int(0),
                    max_body: regs.int(1),
                    max_text: self.limits.max_string,
                    at_most: regs.int(2),
                };
                let (server, result) = requests.listen(server, schedule, network);
                let failed = i64::from(result.is_err());
                let why = room.copy(&result.err().unwrap_or_default())?;
                regs.give_all([failed, server as i64], [why]);
            }
            Native::NextRequest => match requests.next(regs.int(0) as u64, schedule.me()) {
                Ok(next) => regs.give_option(next.map(|id| [id as i64]), 0)?,
                Err(waits) => return self.wait(waits, at),
            },
            Native::TakeRequest => {
                let request = requests.take(regs.int(0) as u64, schedule);
                let missing = i64::from(request.is_none());
                let request = request.unwrap_or_default();
                let [body, bytes] = body(request.body, room.meter)?;
                let objects = [
                    text(request.method, room.meter)?,
                    text(request.url, room.meter)?,
                    pairs(request.headers, room.meter)?,
                    body,
                    bytes,
                ];
                regs.give_all([missing], objects);
            }
            Native::GiveResponse => {
                let id = regs.int(0) as u64;
                let body = given_body(&regs, 3, 4);
                let _charge = Charge::new(size(strings(regs.slot(2)), body), room.meter)?;
                let headers = headers(regs.slot(2));
                let response = Response::new(regs.int(1), headers, body.to_vec());
                let response = response.map_err(TrapKind::NotHttp)?;
                requests.respond(id, response, network);
                self.take_events(now);
            }
            Native::Exchange => {
                let make = || {
                    let texts = [1, 2].map(|i| regs.str(i));
                    let body = given_body(&regs, 4, 5);
                    let size = size(strings(regs.slot(3)).chain(texts), body);
                    let charge = Charge::new(size, room.meter)?;
                    let [method, url] = texts.map(str::to_string);
                    let request = Request {
                        method,
                        url,
                        headers: headers(regs.slot(3)),
                        body: body.to_vec(),
                    };
                    Ok((request, charge))
                };
                let max_body = self.limits.max_string;
                let at_most = regs.int(0);
                let answer = requests.exchange(at_most, now, max_body, make, schedule, network);
                let Some(answer) = answer? else {
                    return self.wait(Waits::ForNetwork, at);
                };
                let (words, headers, given, why) = answer_parts(answer);
                let [body, bytes] = body(given, room.meter)?;
                let objects = [
                    pairs(headers, room.meter)?,
                    body,
                    bytes,
                    text(why, room.meter)?,
                ];
                regs.give_all(words, objects);
            }
            _ => unreachable!("only for functions that use the network"),
        }
        Ok(())
    }

    /// Deals with what has happened in the network, and with requests whose time is
    /// up. The current task has been set aside, or has ended.
    pub fn look_outside(&mut self, now: i64) {
        while let Some(task) = self.requests.give_up_late(now, self.host.network) {
            self.end(task);
        }
        self.take_events(now);
    }

    fn take_events(&mut self, now: i64) {
        let schedule = &mut self.tasks.schedule;
        let Host {
            network,
            databases,
            input,
            ..
        } = &self.host;
        self.requests
            .take_events(now, schedule, *network, databases, *input, &self.meter);
        self.requests.take_interrupts(schedule, &self.devices.lines);
    }

    /// Ends a request because of an error, and everything that was done for it. The
    /// current task has been set aside.
    pub fn give_up(&mut self, task: TaskId, id: u64) {
        let response = Response::empty(500);
        self.requests.respond(id, response, self.host.network);
        self.end(task);
    }

    /// To be called when a task is gone.
    pub fn let_go(&mut self, links: Links) {
        let (network, databases) = (self.host.network, &self.host.databases);
        self.requests.let_go(links, network, &**databases);
        self.devices.let_go(links, &mut self.tasks.schedule);
    }

    fn databases(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: &mut At<'m>,
    ) -> Result<()> {
        if func == Native::FailTransaction {
            let (words, objects) = self.stack.window(*at);
            let regs = Registers::new(func, args, results, at.func, words, objects);
            if let Some((id, databases)) = &object(regs.slot(0)).link().to {
                databases.fail(*id, SqlError::Failed(regs.str(1).to_string()));
            }
            return Ok(());
        }
        let now = self.host.clock.elapsed();
        let schedule = &mut self.tasks.schedule;
        let step = self
            .requests
            .before_call(now, schedule, &*self.host.databases);
        let (tried, result) = match step {
            Step::Wait(waits) => return self.wait(waits, at),
            Step::Start(tried) => (tried, self.start_call(func, args, results, *at)),
            Step::Done(tried, result) => (tried, result),
        };
        let schedule = &mut self.tasks.schedule;
        match self.requests.after_call(tried, result, schedule) {
            Ok(result) => self.end_call(func, args, results, *at, outcome(result)?),
            Err(waits) => self.wait(waits, at),
        }
    }

    /// Starts one of the calls.
    fn start_call(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: At<'m>,
    ) -> std::result::Result<Done, Refused> {
        let databases = &self.host.databases;
        let now = self.host.clock.now();
        let left = self.steps_left();
        let room = Room::new(&self.meter, &self.memory, self.limits, &self.host);
        let (words, objects) = self.stack.window(at);
        let regs = Registers::new(func, args, results, at.func, words, objects);
        let texts = |slot| strings(slot).collect::<Vec<_>>();
        // The number of a database or transaction.
        let find = |slot| match object(slot).link().to {
            Some((id, _)) => Ok(id),
            None => Err(no_such_database()),
        };
        match func {
            Native::OpenDatabase => databases
                .open(Some(regs.str(0)), &texts(regs.slot(1)), now)
                .map(Done::Opened),
            Native::ConnectDatabase => databases
                .connect(regs.str(0), &texts(regs.slot(1)), now)
                .map(Done::Opened),
            Native::OpenMemory => databases
                .open(None, &texts(regs.slot(0)), now)
                .map(Done::Opened),
            Native::BeginTransaction => databases.begin(find(regs.slot(0))?).map(Done::Opened),
            Native::CommitTransaction => databases.commit(find(regs.slot(0))?).map(Done::Committed),
            _ => {
                let values = object(regs.slot(3));
                let (words, _) = values.words().as_chunks();
                let (objects, _) = values.objects().as_chunks();
                let values = words.iter().zip(objects);
                let values = values.map(|(&[kind, int, float], [text, bytes])| {
                    Value::from_cell(Cell {
                        kind: kind.int(),
                        int: int.int(),
                        float: float.float(),
                        text: object(text).str(),
                        bytes: object(bytes).bytes(),
                    })
                });
                let values: Vec<Value> = values.collect();
                let query = Query {
                    wants: Wants::from(regs.int(0)),
                    texts: texts(regs.slot(2)),
                    values: &values,
                    room: room.meter.left(),
                    max_text: room.max,
                    steps: left,
                };
                let id = find(regs.slot(1))?;
                databases.ask(id, &query, now).map(Done::Answered)
            }
        }
    }

    /// Gives the program what came of a call.
    fn end_call(
        &mut self,
        func: Native,
        args: ArgsIdx,
        results: ArgsIdx,
        at: At<'m>,
        result: std::result::Result<Done, SqlError>,
    ) -> Result<()> {
        let databases = Rc::clone(&self.host.databases);
        let room = Room::new(&self.meter, &self.memory, self.limits, &self.host);
        let (words, objects) = self.stack.window(at);
        let mut regs = Registers::new(func, args, results, at.func, words, objects);
        let (done, error) = match result {
            Ok(done) => (Some(done), None),
            Err(error) => (None, Some(error)),
        };
        let failed = i64::from(error.is_some());
        let (variant, why) = error.as_ref().map_or((0, ""), SqlError::parts);
        // Comes first, as this closes it if there is not enough memory for the rest.
        let link = |id: Option<u64>| {
            let to = id.map(|id| (id, Rc::clone(&databases)));
            Link::new(to, room.meter).map(|link| Slot::from(Object::Link(link)))
        };
        match func {
            Native::AskDatabase => {
                let answer = match done {
                    Some(Done::Answered(answer)) => answer,
                    _ => Default::default(),
                };
                let is_open = answer.open.is_some();
                let change = link(answer.open)?;
                let nothing = room.copy("")?;
                let no_bytes = room.bytes(&[])?;
                let width = Files {
                    words: 3,
                    objects: 2,
                };
                let mut cells = List::new(width, room.meter)?;
                for value in &answer.values {
                    let Cell {
                        kind,
                        int,
                        float,
                        text,
                        bytes,
                    } = value.cell();
                    let text = match text {
                        Some(text) => room.copy(&text)?,
                        None => nothing.clone(),
                    };
                    let bytes = match bytes {
                        Some(bytes) => room.bytes(&[bytes])?,
                        None => no_bytes.clone(),
                    };
                    let words = [Word::from(kind), int.into(), float.into()];
                    cells.push_parts(words, [text, bytes])?;
                }
                let columns = room.list(answer.columns.iter())?;
                let changed = i64::try_from(answer.changed).unwrap_or(i64::MAX);
                let words: [Word; 4] = [
                    failed.into(),
                    changed.into(),
                    is_open.into(),
                    variant.into(),
                ];
                let cells = Object::List(cells).into();
                let why = room.copy(why)?;
                regs.give_all(words, [columns, cells, change, why]);
                self.pay(answer.steps);
            }
            Native::CommitTransaction => {
                let changed = match done {
                    Some(Done::Committed(changed)) => i64::try_from(changed).unwrap_or(i64::MAX),
                    _ => 0,
                };
                regs.give_all([failed, changed.max(variant)], [room.copy(why)?]);
            }
            _ => {
                let opened = link(done.and_then(|done| done.opened()))?;
                regs.give_all([failed, variant], [opened, room.copy(why)?]);
            }
        }
        Ok(())
    }
}
