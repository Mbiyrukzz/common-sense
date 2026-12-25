//! HTTP: servers, the requests that they get, those that the program sends, and URLs.
//!
//! The functions that use the network say whether the current task has to wait. If so, they have
//! done nothing else, and are called again after that.

use cns_system::network::RealNetwork;
use cns_vm::requests::{Memory, NewServer, answer_parts, size};
use cns_vm::schedule::Waits;
use cns_vm::text::{MakeList, MakeText};
use cns_vm::{Headers, Request, Response, SimulatedNetwork, TrapKind, http};

use crate::clock::{is_simulated, seed, with_clock};
use crate::objects::{Item, Items, List, ListKind, MAX_TEXT, New, NewList, Own, Str, Text, for_c};
use crate::or_stop;
use crate::sql::use_events;
use crate::tasks::with;

/// The name of a header, and its value.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Pair {
    name: *mut Text,
    value: *mut Text,
}

// SAFETY: C has two pointers to Strings.
unsafe impl Item for Pair {}

type Pairs<'a> = Items<'a, Pair>;

impl<'a> Pairs<'a> {
    fn iter(&self) -> impl Iterator<Item = [&'a str; 2]> {
        self.slice().iter().map(|pair| {
            // SAFETY: both are Strings, and stay as long as the List does.
            [pair.name, pair.value].map(|text| unsafe { Str::new(text) }.str())
        })
    }

    fn headers(&self) -> Headers {
        let pairs = self.iter();
        pairs.map(|pair| pair.map(str::to_string).into()).collect()
    }
}

/// A List of these. `lists` is its type in C.
fn pairs(lists: *const ListKind, headers: &Headers) -> *mut List {
    // SAFETY: C hands over the kind of such a List.
    let mut list = unsafe { Own::new_list(lists) };
    for (name, value) in headers {
        let added = list.add(|| {
            let name = Own::text(name)?;
            let value = Own::text(value)?;
            Ok(Pair {
                name: name.give(),
                value: value.give(),
            })
        });
        or_stop(added);
    }
    list.give()
}

fn text(text: &str) -> *mut Text {
    or_stop(New.copy(text))
}

fn now() -> i64 {
    with_clock(|clock| clock.elapsed())
}

/// Lets the program use the network of this computer.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_use_network() {
    let network = RealNetwork::new();
    use_events(network.events());
    with(|tasks| tasks.network = Box::new(network));
}

/// The same in a program that watches itself, unless this run is simulated.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate_network() {
    if !is_simulated() {
        return cns_use_network();
    }
    let faults = std::env::var_os("CNS_FAULTS").and(seed());
    let network = faults.map_or_else(SimulatedNetwork::default, SimulatedNetwork::with_faults);
    with(|tasks| tasks.network = Box::new(network));
}

for_c! {
    fn cns_listen(
        port: i64, max_body: i64, at_most: i64, host: Str,
        failed: &mut i64, server: &mut i64, why: &mut *mut Text,
    ) -> bool {
        let _ = now();
        let new = NewServer { host: host.str(), port, max_body, max_text: MAX_TEXT, at_most };
        let (number, result) = with(|tasks| {
            tasks.requests.listen(new, &mut tasks.schedule, &*tasks.network)
        });
        *failed = result.is_err().into();
        *server = number as i64;
        *why = text(&result.err().unwrap_or_default());
        false
    }

    fn cns_next_request(server: i64, is_none: &mut i64, request: &mut i64) -> bool {
        let _ = now();
        let next = with(|tasks| {
            let next = tasks.requests.next(server as u64, tasks.schedule.me());
            next.map_err(|waits| tasks.schedule.wait(waits))
        });
        let Ok(next) = next else { return true };
        *is_none = next.is_none().into();
        *request = next.unwrap_or(0) as i64;
        false
    }

    fn cns_take_request(
        lists: *const ListKind, id: i64, is_none: &mut i64,
        method: &mut *mut Text, url: &mut *mut Text, headers: &mut *mut List, body: &mut *mut Text,
    ) -> bool {
        let _ = now();
        let request = with(|tasks| tasks.requests.take(id as u64, &mut tasks.schedule));
        *is_none = request.is_none().into();
        let request = request.unwrap_or_default();
        *method = text(&request.method);
        *url = text(&request.url);
        *headers = pairs(lists, &request.headers);
        *body = text(&request.body);
        false
    }

    fn cns_give_response(id: i64, status: i64, headers: Pairs, body: Str) -> bool {
        let now = now();
        let texts = headers.iter().flatten().chain([body.str()]);
        let _charge = or_stop(New.hold(size(texts)));
        let response = Response::new(status, headers.headers(), body.str().to_string());
        let response = or_stop(response.map_err(TrapKind::NotHttp));
        with(|tasks| {
            tasks.requests.respond(id as u64, response, &*tasks.network);
            tasks.take_events(now);
        });
        false
    }

    fn cns_exchange(
        lists: *const ListKind, at_most: i64, method: Str, url: Str, headers: Pairs, body: Str,
        failed: &mut i64, status: &mut i64, variant: &mut i64,
        got_headers: &mut *mut List, got_body: &mut *mut Text, why: &mut *mut Text,
    ) -> bool {
        let now = now();
        let make = || {
            let texts = [method, url, body].map(Str::str);
            let charge = New.hold(size(headers.iter().flatten().chain(texts)))?;
            let [method, url, body] = texts.map(str::to_string);
            Ok((Request { method, url, headers: headers.headers(), body }, charge))
        };
        let answer = with(|tasks| {
            let schedule = &mut tasks.schedule;
            let network = &*tasks.network;
            let answer = tasks.requests.exchange(at_most, now, MAX_TEXT, make, schedule, network);
            if let Ok(None) = answer {
                schedule.wait(Waits::ForNetwork);
            }
            answer
        });
        let Some(answer) = or_stop(answer) else { return true };
        let (words, headers, body, reason) = answer_parts(answer);
        [*failed, *status, *variant] = words;
        *got_headers = pairs(lists, &headers);
        *got_body = text(&body);
        *why = text(&reason);
        false
    }

    fn cns_url_encode(text: Str) -> *mut Text {
        let text = text.str();
        or_stop(New.text(http::encoded_size(text), || http::encode(text)))
    }

    fn cns_url_fits(method: Str, url: Str, wanted: Str, path: Str) -> bool {
        or_stop(http::fits(method.str(), url.str(), wanted.str(), path.str()))
    }

    fn cns_url_parts(lists: *const ListKind, url: Str) -> *mut List {
        or_stop(New.check(url.str().len()));
        or_stop(NewList(lists).list(http::parts(url.str())))
    }

    fn cns_url_query(url: Str, name: Str, is_none: &mut i64, value: &mut *mut Text) {
        or_stop(New.check(url.str().len()));
        let found = http::query(url.str(), name.str());
        *is_none = found.is_none().into();
        *value = text(&found.unwrap_or_default());
    }
}
