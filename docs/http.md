# HTTP

*Status: approved. The [steps](#steps) say what is implemented. How to use that is in the
[language reference](language.md#http).*

A backend answers requests, and sends some to others. This document says how both look, what happens when something goes
wrong, and in which order to build it. [Choices](#choices) gives the reasons.

## Example

```
import std/http

struct Shop: http.Service {
    stock: Map<String, Int>

    fn answer(self, request: http.Request) -> http.Response {
        if request.is("GET", "/stock/_") { return self.count(request.part(1)) }
        return http.text(404, "there is nothing here")
    }

    fn count(self, item: String) -> http.Response {
        return match self.stock.get(item) {
            Some(count) => http.json(200, count)
            None => http.text(404, "we do not sell ${item}")
        }
    }
}

fn main() {
    match http.serve(8080, Shop { stock: ["tea": 10] }) {
        Ok(count) => print("answered ${count} requests")
        Err(message) => print("cannot start: ${message}")
    }
}
```

```
$ curl http://localhost:8080/stock/tea
10
```

## Services

A service is a type with the trait `http.Service`, which has one method: `answer` gets a request and gives the response.

`http.serve(port, service)` waits for requests and answers them. Each gets a task of its own, so while one waits for
something, the others go on. It returns when the program is told to stop, with Ctrl-C or the signal `SIGTERM`. It then
takes no new requests, finishes those it has, and gives `Ok` with how many there were in total. A second Ctrl-C ends the program
at once. If it cannot start, for example because another program uses the port, it gives an `Err` that says why.

Only programs on the same computer can reach the service, unless the [settings](#settings) say otherwise.

### Data that changes

`self` cannot change, as all requests read it at the same time. What has to be there the next time belongs in a
[database](databases.md). As everywhere, other data that changes belongs to one task, and the others ask it through a channel:

```
struct Shop: http.Service {
    stock: Channel<Ask>
    // ...
}

fn main() {
    let stock: Channel<Ask> = Channel.new(100)
    scope {
        spawn keep_stock(stock)
        let _ = http.serve(8080, Shop { stock: stock })
        stock.close()
    }
}
```

`keep_stock` is like the one in the [design for tasks](tasks.md#channels). When the service has stopped, closing the
channel ends it too.

### Testing a service

`answer` is a method like any other. So most tests need no network:

```
let shop = Shop { stock: ["tea": 10] }
assert(shop.answer(http.Request.new("GET", "/stock/tea")).body == "10")
```

## Requests

```
struct Request {
    method: String            // "GET"
    url: String               // "/stock/tea?unit=kg", or all of it when sending
    headers: List<Header>     // each with a `name` in small letters, and a `value`
    body: String
}
```

| Method | Gives |
|---|---|
| `Request.new(method, url)` | a request without headers and body |
| `is(method, path)` | whether it is this method and path. `_` stands for any one part of the path that is not empty |
| `part(position)` | a part of the path: in `/stock/tea`, `part(0)` is `stock` and `part(1)` is `tea` |
| `query(name)` | what the URL has for this name behind the `?`, as an Option |
| `header(name)` | the first header with this name, as an Option. Capitals make no difference |
| `with_header(name, value)` | the request with this header instead of those with the same name |
| `with_json(value)` | the request with this body, and the header that says what it is |

- `part` and `query` give the text that is meant, so `caf%C3%A9` is `café`. `/` is only a separator where it was sent
  as one.
- To send several headers with the same name, a program adds them to the List `headers`.
- `is` stops the program if the method or path is one that no request can have, such as `"get"` or `"stock"`.
  Otherwise such a mistake would look like a wrong URL.
- A `HEAD` request arrives as a `GET`, and its response goes out without the body.

## Responses

```
struct Response {
    status: Int
    headers: List<Header>
    body: String
}
```

| | Gives |
|---|---|
| `http.text(status, text)` | a response with text |
| `http.json(status, value)` | a response with JSON |
| `http.bytes(status, kind, bytes)` | a response with an image, or anything else that is no text |
| `http.Response.new(status)` | a response without a body |
| `is_ok()` | whether the status is from 200 to 299 |
| `header(name)` `with_header(name, value)` | the same as for a request |

## When something goes wrong

**In a request.** The server answers these itself, and the program never sees them:

| Status | If the request |
|---|---|
| 400 | is not valid HTTP/1.1, leaves open where it ends, or says that its body is a text, which is not UTF-8 |
| 408 | takes longer than 10 seconds until its headers are there, or longer than `at_most` until all of it is |
| 413 | has a body that is larger than the settings allow |
| 431 | has more than 16 KiB before the body |

**In the program.** An error in `answer`, or in a task that it started, ends only this request. The client gets a 500
that says nothing else, and the reason goes to stderr. All other requests go on:

```
[R0002] Stopped: division by zero
  in Shop.average (shop.cns:14:20)
  in Shop.answer (shop.cns:5:33)
  in a task from main (main.cns:9:11)
While answering GET /average. The server goes on
```

- What comes after the `?` is left out, as it can contain passwords.
- A status or header that HTTP does not allow, such as one with a line break, counts as an error in the program too.
- Tasks that `answer` did not start are not covered. An error in `keep_stock` stops the program, because
  without it no request could be answered any more.
- The program also stops if its budget is spent, or if its output cannot be written.
- All tasks share the memory and the number of nested calls. A request that needs too much of them can make others fail as
  well, but only until it is stopped itself. The server needs some for each new request, and waits if there is none.

**In time.** Every request has to be answered within 30 seconds of its arrival. After that its task is stopped, and
the client gets a 503. If the client leaves earlier, the task still goes on to its end.

### Settings

```
var settings = http.Settings.new(8080)
settings.host = "0.0.0.0"
let result = http.serve_with(settings, shop)
```

| Field | Default | Says |
|---|---|---|
| `port` | | where to listen |
| `host` | `"127.0.0.1"` | who can reach the service. The default is only this computer, `"0.0.0.0"` is everybody |
| `max_requests` | 1,000 | how many are answered at the same time. More have to wait |
| `max_body` | 1 MiB | how many bytes a body can have |
| `at_most` | 30 seconds | how long a request can take, with the time it has to wait |

There can be 10,000 connections, or as many as the system allows. One that has not been used for a minute is closed.
If there are too many, the one that was not used for the longest time has to go.

## Sending requests

```
fn price(item: String) -> Result<Decimal, String> {
    let url = "https://prices.example/items/${http.encode(item)}"
    let response = match http.get(url) {
        Ok(response) => response
        Err(error) => return Err("cannot ask for the price: ${error}")
    }
    if !response.is_ok() { return Err("the status was ${response.status}") }
    return match response.body.parse_decimal() {
        Some(price) => Ok(price)
        None => Err("this is not a price: ${response.body}")
    }
}
```

| Call | Sends |
|---|---|
| `http.get(url)` | a `GET`, and waits at most 30 seconds |
| `http.post(url, value)` | a `POST` with JSON, and waits as long |
| `http.send(request, at_most)` | any request, and waits at most this Duration |

All of them give a `Result<http.Response, http.Error>`. The error has a text form. `http.encode(text)` makes a text fit
for a part of a path, or for a value behind the `?`.

```
enum Error {
    NotSent(String)      // the other side has not seen the request
    NoAnswer(String)     // it may have seen it, but there is no answer
    BadAnswer(String)    // the answer is no HTTP, too large or no text
}
```

The first two make a difference if the request changes something. After `NotSent`, a payment can be sent again. After
`NoAnswer`, nobody knows whether it was made.

- If the time is up before there is a connection, that is a `NotSent` as well.
- Any status is an `Ok`, also 404 and 500: the other side did answer.
- A redirect is an answer like the others, with the new URL in the header `location`. It is not followed.
- For `https`, the certificate has to be right, as judged by those that the system trusts. This cannot be turned off.
  The variable `SSL_CERT_FILE` can name a file with others to trust.
- If the task is stopped, for example by `wait_at_most`, the connection is closed. The other side may have seen the
  request.
- A body can have up to 64 MiB, like a file.

## Effects

Listening and sending have the effect [`net`](effects.md). So a package that does either needs `allow = ["net"]`:

```
[dependencies]
payments = { path = "../payments", allow = ["net"] }
```

Making requests and responses, and reading them, is no effect. A package can have services without `net`, since what
`answer` does counts for the code that chose the service. `std` itself is no package that anybody has to allow.

## Simulated runs

With `--now`, `--seed` and `--seeds`, no port is opened, and nothing leaves the program. The network then consists of
the services that the program itself has started. So a test can start one, and send requests to it:

```
fn main() {
    scope {
        let server = spawn http.serve(8080, shop.Shop { stock: ["tea": 10] })
        match http.get("http://localhost:8080/stock/tea") {
            Ok(response) => assert(response.body == "10")
            Err(_) => assert(false)
        }
        server.cancel()
    }
}
```

- Each request takes a millisecond of simulated time to arrive. As the clock moves only when all tasks wait, the
  service is ready by then. In a real run, this test could be too early.
- With `settings.host = "prices.example"` and port 443, a service stands for `https://prices.example`. So the test can
  play the other side, and the program does not have to know about it.
- A URL for which there is no service gives `NotSent`.
- An error in `answer` stops the program, so that `--seeds` finds it.

`cns run --seeds 1000 --faults` also lets requests fail at random: some are not sent, some get no answer although the
service has seen them, and some are slow. The seed decides which, so each failure can be repeated. This finds payments
that are made twice because the program did not expect to lose an answer.

Two kinds came up only when this was built. A request can get lost without anybody having seen it, so that who assumes
that it worked is wrong too. And it can arrive after the program has given up. That finds programs that ask whether
the first payment arrived, hear that it did not, and pay again. After a run, `cns` lists the requests that went wrong.

## What this does not do

- Forms with files in them (`multipart/form-data`) arrive as [Bytes](language.md#bytes), and the program has to take them apart. A file that is sent alone needs nothing.
- The server speaks HTTP/1.1 without TLS. For the internet, it belongs behind a proxy such as Caddy or nginx, which
  adds TLS and HTTP/2.
- Bodies are sent and received as a whole. There are no streams and no WebSockets. WebSockets come with [version 0.8](roadmap.md#08-services-that-speak-their-own-protocol).
- Requests go out as HTTP/1.1, which all servers speak. They do not ask for compressed answers, and use no proxy.
- A certificate that was withdrawn before its time still counts. Finding out would take another request to somebody else.
- A package with `net` can reach everything that the computer can, including services that only listen there. The same
  goes for a URL that comes from outside: check it before sending something there.

## Choices

**A trait, not a loop over requests.** `for request in server { spawn answer(request) }` would look like a channel,
and show that there are tasks. But then every program would have to remember the limit, the deadline, the 500, and
that an error must not end the others. What is missing would only show in production.

**An error ends the request, not the program.** The [design for tasks](tasks.md#choices) left this open. It is safe
here, because a task shares nothing that could be left half changed, and because what it started ends with it. Only
`serve` does this for now. A program could want the same for its own tasks, but then it has to say what happens next,
and that needs a design.

**`std/http` has to be imported, `File` does not.** Many programs have a type `Request` of their own, and two of our
own do. With `http.` in front, nothing gets in the way. It is also the first part of the standard library, and is
written in cns-lang like any other module. Only the few functions that reach the network are part of the VM.

**`is` and `part`, not a table of routes.** Functions are no values, so a table could not say what to call. Methods
and paths in an `if` can be read from top to bottom, and the first that fits counts. Shorter would be a `match` with
patterns such as `"GET /stock/${item}"`. That would be useful for all Strings, so it belongs in a design of its own.
`is` stays right either way.

**`with_header` replaces.** Otherwise `with_json` after a header of one's own would send two that contradict each other.
The few headers that may appear several times, such as `set-cookie`, go into the List.

**The status is always written.** `http.json(200, ...)` is as short as a function for each status, and nobody has to
look up which there are.

**Three kinds of errors when sending.** A program can hardly do anything different for a wrong name and a refused
connection. But whether the request may have arrived decides if it can be sent again.

**Connections are used again, but not always.** A new one for each request would cost up to three more round trips, and
a program that sends 500 requests per second would soon run out of ports. But the other side can close an old
connection just when a request arrives there, and nobody could tell whether it was seen. So requests that only read are sent
again in this case. The others only use a connection that was idle for less than a second. The usual servers wait for at least two
before they close one. An idle connection is closed after 30 seconds. If there are more than 100 to the same place, the others
only stay for a second. That is enough for a program that goes on sending: closing them at once made it three times slower.

**Only this computer by default.** A program that somebody tries out should not be open to everyone in the same café.
The price is one line for a server in a container, and `cns` says on stderr where it listens.

**A client that leaves does not stop its request.** Otherwise a phone without reception could stop an order between
two steps. The deadline still ends what takes too long.

**Redirects are not followed.** The request may contain a password, which would go to wherever the answer says.

**Reading requests is strict.** If a proxy and the server disagree on where a request ends, somebody can hide a second
one in it. So a request with two lengths, or with a length and chunks, is an error, as with fields that appear twice
in JSON.

**Text only, at first.** Most backends speak JSON. Bytes are useful for files as well, and deserve their own type instead
of a second kind of body. This type is [there](language.md#bytes) by now. `body` has stayed a String, as most programs want one, and `bytes()` gives what is no text.

**The VM stays in one thread.** Routing, reading JSON, and making the answer took 6 µs for each request, in a task of
its own. So the VM is not what limits a service that mostly waits. Several VMs can come later, but could not share
what is in `keep_stock`.

## In the compiler and the VM

- The services have a thread of their own, next to that of the VM. It accepts connections, reads whole requests, and
  writes responses. The VM gets requests through a queue, and sleeps there until something arrives or the next alarm
  is due. So a calculation that takes long does not keep the network waiting, nor the other way round. Native programs, which run
  on all cores, can have [several such threads](cores.md#how-it-works).
- I tried four ways on a laptop with four cores, with 64 connections and 20 µs of work in the VM for each request:

  | | Requests per second | With 10,000 idle connections | Crates |
  |---|---|---|---|
  | a thread for each connection | 44,000 | fails after 2,535 threads | 0 |
  | an event loop in the thread of the VM | 29,000 | 1 thread | 3 |
  | **an event loop in its own thread** | 44,000 | 2 threads, 3 MB | 3 |
  | the library `hyper` | 44,000 | 4 threads, 35 MB | 18 |

  The programs that sent the requests ran on the same four cores.
- The finished server answers 38,000 requests per second, and 37,000 with 9,900 idle connections. Then it has 2 threads
  and takes 10 MB. For each of these requests, the VM reads JSON and makes some.
- Sending has a second thread like this, which starts with the first request. A program that sends 64 or 1,000 small requests
  at a time gets about 55,000 answers per second from a service on the same computer, and 14,000 if it sends one after the
  other.
- The system can only look up names in a way that keeps the caller waiting, for up to half a minute. So each lookup has a
  thread while it lasts, with up to 64 of them. Often, a name has addresses of both kinds, and IPv6 does not work. So a second
  address is tried after 250 ms, while the first one still has its chance.
- Whether a request goes out or its time is up is decided by one flag that both threads can take, and whoever is first has it.
  So the program knows for sure whether the other side can have seen something.
- The event loop uses the crate `mio`, as Rust's own library has nothing for this. The signals come from
  `signal-hook`. `socket2` asks for a longer queue of new connections. While the system makes room for more open
  files, which takes up to 18 ms, the usual queue of 128 overflows, and those clients try again only after a second.
  TLS for sending uses `rustls`, which brings 11 more crates and makes `cns` 3.8 MB larger. All of them are only in
  `cns-cli`. The VM still depends on nothing, and knows the network as a part of its `Host`, like the clock and the disk.
- The first plan was to use `rustls` with `ring`, which is 2.3 MB smaller. But `rustls` no longer recommends it, as it has no
  protection against computers that could read today's connections in some years. `aws-lc-rs` has that. It is in C, so
  building `cns` needs a C compiler, and takes half a minute longer the first time.
- Reading HTTP/1.1 is our own code, kept apart from the sockets. So it can be tested with any bytes, cut anywhere, and
  compared with `httparse`, which many Rust programs use. That crate does not decide where a body ends, which is the
  difficult part.
- To contain errors, the VM stops the task as if somebody had cancelled it. I tried this in a copy: 240 tasks with
  others inside, of which 220 fail in eight different ways while they hold memory, wait or send. With 120 seeds, the
  others always went on, and nothing was left behind.
- The names and functions here are not only on paper: I wrote a stand-in for `std/http` in the language as it is, with
  a channel as the network. The examples compile with it, and a service with three clients that buy the same tea gave
  the right answers with 300 seeds.
- There is one new code for stopping, R0022: a method, path, status or header that HTTP does not have.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. `std/http` with requests, responses and services; `serve` and `send` in simulated runs; containing errors; the
   effect `net`. A real run says that it is not supported yet. *Test:* random services and clients give the same
   results with every seed. Services that fail leave no memory and no task behind. *Done.*
2. `serve` for real, with the settings, limits, and stopping. *Test:* random requests, whole and broken, cut into
   random pieces, get the same answers as in a simulated run. 10,000 connections stay open while others are answered.
   *Done.*
3. `send` for real, with `https`. *Test:* against our own server and against that of Python. Wrong certificates are
   refused, and for every moment at which a connection can break, `NotSent` is only given if the other side has seen
   nothing. *Done.*
4. `--faults`. *Test:* a program that pays twice after a lost answer is found, and its seed repeats it. One that does it
   right passes. *Done.*

Left for later: streams, forms with files, several VMs, containing errors in other
tasks, and limiting `net` to addresses. Databases and making JSON from structs get
designs of their own.
