//! HTTP: servers, the requests that they get, those that the program sends, and URLs.
//!
//! The functions that use the network say whether the current task has to wait. If so, they have
//! done nothing else, and are called again after that.

use cns_system::network::RealNetwork;
use cns_vm::bytes::{MakeBytes, text_or_bytes};
use cns_vm::requests::{Memory, NewServer, answer_parts, size};
use cns_vm::schedule::Waits;
use cns_vm::text::{MakeList, MakeText};
use cns_vm::{Headers, Request, Response, SimulatedNetwork, TrapKind, http};

use crate::clock::{is_simulated, seed, threads, with_clock};
use crate::objects::{
    Blob, Item, Items, List, ListKind, MAX_TEXT, New, NewList, Own, Str, Text, for_c,
};
use crate::or_stop;
use crate::tasks::{or_wait, use_events, with};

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

/// Gives a body to the program: as a String, or as Bytes if it is no text.
fn give_body(body: &[u8], as_text: &mut *mut Text, as_bytes: &mut *mut Text) {
    let (body, bytes) = text_or_bytes(body);
    *as_text = text(body);
    *as_bytes = or_stop(New.bytes(&[bytes]));
}

/// The other way round. A program sets only one of them, and otherwise the text counts.
fn given_body<'a>(text: Str<'a>, bytes: Blob<'a>) -> &'a [u8] {
    match text.str() {
        "" => bytes.bytes(),
        text => text.as_bytes(),
    }
}

fn now() -> i64 {
    with_clock(|clock| clock.elapsed())
}

/// Up to glibc 2.33, the C library of Linux loads others for looking up names, at the first lookup. If there is no room for
/// their files then, it never tries again, and the program does not find any name from then on. At its start, there is room.
#[cfg(target_os = "linux")]
pub fn load_lookups() {
    use std::ffi::{c_char, c_int, c_void};

    unsafe extern "C" {
        fn dlopen(file: *const c_char, how: c_int) -> *mut c_void;
    }
    /// With everything that they need themselves.
    const NOW: c_int = 2;
    for library in [c"libnss_files.so.2", c"libnss_dns.so.2"] {
        // SAFETY: the name ends with a zero, and this is a part of the C library. Without one, nothing happens.
        unsafe { dlopen(library.as_ptr(), NOW) };
    }
}

#[cfg(not(target_os = "linux"))]
pub fn load_lookups() {}

/// Lets the program use the network of this computer.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_use_network() {
    load_lookups();
    let network = RealNetwork::new(threads());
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
        let started = or_wait(|tasks| {
            Ok(tasks.requests.listen(new, &mut tasks.schedule, &*tasks.network))
        });
        let Some((number, result)) = started else { return true };
        *failed = result.is_err().into();
        *server = number as i64;
        *why = text(&result.err().unwrap_or_default());
        false
    }

    fn cns_next_request(server: i64, is_none: &mut i64, request: &mut i64) -> bool {
        let _ = now();
        let next = or_wait(|tasks| tasks.requests.next(server as u64, tasks.schedule.me()));
        let Some(next) = next else { return true };
        *is_none = next.is_none().into();
        *request = next.unwrap_or(0) as i64;
        false
    }

    fn cns_take_request(
        lists: *const ListKind, id: i64, is_none: &mut i64,
        method: &mut *mut Text, url: &mut *mut Text, headers: &mut *mut List,
        body: &mut *mut Text, bytes: &mut *mut Text,
    ) -> bool {
        let _ = now();
        let request = or_wait(|tasks| Ok(tasks.requests.take(id as u64, &mut tasks.schedule)));
        let Some(request) = request else { return true };
        *is_none = request.is_none().into();
        let request = request.unwrap_or_default();
        *method = text(&request.method);
        *url = text(&request.url);
        *headers = pairs(lists, &request.headers);
        give_body(&request.body, body, bytes);
        false
    }

    fn cns_give_response(id: i64, status: i64, headers: Pairs, body: Str, bytes: Blob) -> bool {
        let now = now();
        let body = given_body(body, bytes);
        let _charge = or_stop(New.hold(size(headers.iter().flatten(), body)));
        let response = Response::new(status, headers.headers(), body.to_vec());
        let response = or_stop(response.map_err(TrapKind::NotHttp));
        with(|tasks| {
            tasks.requests.respond(id as u64, response, &*tasks.network);
            tasks.take_events(now);
        });
        false
    }

    fn cns_exchange(
        lists: *const ListKind,
        at_most: i64, method: Str, url: Str, headers: Pairs, body: Str, bytes: Blob,
        failed: &mut i64, status: &mut i64, variant: &mut i64, got_headers: &mut *mut List,
        got_body: &mut *mut Text, got_bytes: &mut *mut Text, why: &mut *mut Text,
    ) -> bool {
        let now = now();
        let make = || {
            let texts = [method, url].map(Str::str);
            let body = given_body(body, bytes);
            let charge = New.hold(size(headers.iter().flatten().chain(texts), body))?;
            let [method, url] = texts.map(str::to_string);
            Ok((Request { method, url, headers: headers.headers(), body: body.to_vec() }, charge))
        };
        let answer = or_wait(|tasks| {
            let schedule = &mut tasks.schedule;
            let network = &*tasks.network;
            let answer = tasks.requests.exchange(at_most, now, MAX_TEXT, make, schedule, network);
            answer.transpose().ok_or(Waits::ForNetwork)
        });
        let Some(answer) = answer else { return true };
        let (words, headers, body, reason) = answer_parts(or_stop(answer));
        [*failed, *status, *variant] = words;
        *got_headers = pairs(lists, &headers);
        give_body(&body, got_body, got_bytes);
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
