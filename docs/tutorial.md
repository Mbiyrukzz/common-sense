# Tutorial: a service from nothing

You build a small service here: people sign up for events, and each event has only so many places. It answers requests, keeps everything in a
database, and has tests. On the way, two mistakes get into it. Many services have them, and they hardly ever show while you try things out.
`cns test` finds both.

You should know some other programming language, and have seen `select` and `insert` in SQL. You need to know nothing about cns-lang.

| Step | | Minutes |
|---|---|---|
| 1 | [A project](#1-a-project) | 10 |
| 2 | [What is an event?](#2-what-is-an-event) | 20 |
| 3 | [It answers](#3-it-answers) | 20 |
| 4 | [It remembers](#4-it-remembers) | 25 |
| 5 | [People sign up](#5-people-sign-up) | 25 |
| 6 | [Two want the last place](#6-two-want-the-last-place) | 25 |
| 7 | [An answer gets lost](#7-an-answer-gets-lost) | 15 |
| 8 | [A program of its own](#8-a-program-of-its-own) | 5 |
| 9 | [Your turn](#9-your-turn) | 20 |

The minutes are estimates. You can copy the code, but you will remember more of it if you type it. What a command prints looks here exactly as on your
screen. If something is different and you do not see why, compare your files with the finished service, in
[examples/signup](../examples/signup/src/events.cns).

## Before you start

You need Linux or Windows, `curl`, and `cns`. On Windows, use the terminal "Git Bash", which comes with [Git](https://git-scm.com). It has `curl`, and knows
the quotes in the commands. If there is a [download](https://github.com/Mbiyrukzz/common-sense/releases) for your computer, take that. Its page
says how to install it. Otherwise, build `cns` yourself on Linux, which takes [Rust](https://rustup.rs) and a C compiler:

<!-- read -->
```
git clone https://github.com/Mbiyrukzz/common-sense
cd common-sense
cargo build --release
mkdir -p ~/.local/bin
cp target/release/cns ~/.local/bin/
```

`cns --version` should now work in any folder. If it does not, add `~/.local/bin` to the variable `PATH`.

For VS Code, there is the extension *cns-lang*. It shows mistakes while you type. Everything here also works without it.

## 1. A project

<!-- run -->
```
$ cns new signup
wrote signup/common.toml
wrote signup/src/main.cns
wrote signup/.gitignore
To start it: cd signup && cns run
```

Go into the folder with `cd signup`, and stay there from now on. The program is in `src/main.cns`:

<!-- same src/main.cns -->
```
fn greeting(name: String) -> String {
    return "Hello, ${name}!"
}

fn main() {
    print(greeting("world"))
}

test "it greets by name" {
    assert(greeting("Ann") == "Hello, Ann!")
}
```

- A function says which types it takes, and behind `->` which one it gives. `return` gives it.
- `${...}` puts a value into a text.
- `main` is where the program starts.
- `test` is a part of the language. A test stands next to the code that it is about, and `cns run` leaves it out.

<!-- run -->
```
$ cns run
Hello, world!
$ cns test
main: it greets by name ... ok
1 test passed
```

Now make two mistakes, to see what that looks like. First, change `Hello` in the function to `Hi`:

<!-- try src/main.cns
    return "Hello,
=>
    return "Hi,
-->
```
$ cns test
main: it greets by name ... stopped
[R0021] Stopped: `greeting("Ann") == "Hello, Ann!"` is false
  in test "it greets by name" (src/main.cns:10:5)
To repeat it, use: cns test "it greets by name"

1 of 1 test was stopped
```

Change it back. Then write `greeting(42)` in `main`:

<!-- try src/main.cns
greeting("world")
=>
greeting(42)
-->
```
$ cns run
[E0310] Error: expected String, found Int
   ╭─[ src/main.cns:6:20 ]
   │
 1 │ fn greeting(name: String) -> String {
   │    ────┬───
   │        ╰───── function defined here
   │
 6 │     print(greeting(42))
   │                    ─┬
   │                     ╰── this is Int
   │
   │ Help: convert it with `to_string(...)`
───╯
1 error
```

Nothing has run here: the compiler looks at the whole program first. A mistake that it finds has a number with an `E`, and one that only
shows while the program runs has an `R`. At the bottom, there is often a line that says what helps.

## 2. What is an event?

Somebody will send an event to the service as JSON, such as `{"name": "Bread baking", "places": 2}`. So first, it needs a function that reads this,
and says what is wrong with it. Replace everything in `src/main.cns` with this:

<!-- file src/main.cns -->
```
struct NewEvent: FromJson {
    name: String
    places: Int
}

fn read_event(body: String) -> Result<NewEvent, String> {
    let event: NewEvent = from_json(body.parse_json()?)?
    if event.name.trim() == "" { return Err("name: must not be empty") }
    if event.places < 1 { return Err("places: has to be at least 1") }
    return Ok(event)
}

fn main() {
    for body in ["{\"name\": \"Bread baking\", \"places\": 2}", "{\"name\": \"Chess\"}", "hello"] {
        match read_event(body) {
            Ok(event) => print("${event.name} has ${event.places} places")
            Err(why) => print("no: ${why}")
        }
    }
}

test "an event has at least one place" {
    assert(read_event("{\"name\": \"Chess\", \"places\": 8}")?.places == 8)
    match read_event("{\"name\": \"Chess\", \"places\": 0}") {
        Ok(_) => assert(false)
        Err(why) => assert(why == "places: has to be at least 1")
    }
}
```

<!-- run -->
```
$ cns run
Bread baking has 2 places
no: places: missing
no: line 1, column 1: expected a value
$ cns test
main: an event has at least one place ... ok
1 test passed
```

**A struct** is a value with several fields. `FromJson` behind the colon is a *trait*, which other languages call an interface. With this one, the
compiler makes a function that reads the struct from JSON. It also makes the messages, such as `places: missing`.

**There are no exceptions, and no `null`.** What can go wrong is in the type: a `Result<NewEvent, String>` is either `Ok` with an event, or `Err` with
a String that says why there is none. For a value that may be missing, there is `Option`, which is either `Some` with the value, or `None`.

**`?` is for passing on what went wrong.** `body.parse_json()` gives a Result. With a `?` behind it, you get the value inside, and if there is none,
`read_event` returns the `Err` at once. The first line has this twice: the text can be no JSON at all, or JSON that is not an event.

**`match` looks at which one it is,** and it has to have a line for each. Take out the line with `Err(why)` in `main`, and look at what the compiler
says:

<!-- try src/main.cns
            Err(why) => print("no: ${why}")

=>
-->
```
$ cns run
[E0330] Error: `Err` is not handled
    ╭─[ src/main.cns:15:9 ]
    │
 15 │         match read_event(body) {
    │         ──┬──
    │           ╰──── every variant needs a case
    │
    │ Help: add the missing cases, or `_ => ...` for all others
────╯
1 error
```

Put the line back. In a test, `?` stops the test if there is no value, so there it needs no `match`.

`let` makes a variable that never changes, and `var` one that can. The type comes from the value, so you rarely write it. `event` is an exception:
`from_json` can make many types, and has to know which one you want.

## 3. It answers

A service is a type with the trait `http.Service`. Its function `answer` gets a request, and gives the response. It gets a file of its own. Make
`src/events.cns`:

<!-- file src/events.cns -->
```
import std/http

pub struct Events: http.Service {
    names: List<String>

    fn answer(self, request: http.Request) -> http.Response {
        if request.is("GET", "/events") { return http.json(200, self.names) }
        if request.is("POST", "/events") { return self.add(request) }
        return http.text(404, "there is no such page")
    }

    fn add(self, request: http.Request) -> http.Response {
        return match read_event(request.body) {
            Ok(event) => http.text(201, "${event.name} has ${event.places} places")
            Err(why) => http.text(400, why)
        }
    }
}

struct NewEvent: FromJson {
    name: String
    places: Int
}

fn read_event(body: String) -> Result<NewEvent, String> {
    let event: NewEvent = from_json(body.parse_json()?)?
    if event.name.trim() == "" { return Err("name: must not be empty") }
    if event.places < 1 { return Err("places: has to be at least 1") }
    return Ok(event)
}

test "an event needs places" {
    let service = Events { names: [] }
    let request = http.Request.new("POST", "/events").with_json(["name": "Chess"])
    let response = service.answer(request)
    assert(response.status == 400 && response.body == "places: missing")
}
```

And replace everything in `src/main.cns` with this:

<!-- file src/main.cns -->
```
import std/http
import events

fn main() {
    let service = events.Events { names: ["Bread baking", "Chess"] }
    match http.serve(8080, service) {
        Ok(count) => print("answered ${count} requests")
        Err(why) => print("cannot start: ${why}")
    }
}
```

- `import events` is the file `events.cns` next to this one, and `import std/http` a part of the standard library. What another file may use has a
  `pub` in front of it. So `Events` can be used in `main.cns`, and `read_event` cannot.
- Functions in a struct are its methods. They get the value itself as `self`.
- A `match` can also give a value, as in `add`.
- The test calls `answer` like any other function. It needs no network and no port.

Start it, and leave it running:

<!-- serve -->
```
$ cns run
Listening on http://127.0.0.1:8080
```

If it says that something else uses the port, take another number instead of 8080, in `main.cns` and in all commands with `curl`.

In a second terminal, ask it for something. With `-d`, `curl` sends a `POST`. It puts no line break behind the answer, so your prompt may stand right
after it.

<!-- run -->
```
$ curl localhost:8080/events
["Bread baking","Chess"]
$ curl localhost:8080/events -d '{"name": "Yoga", "places": 12}'
Yoga has 12 places
$ curl localhost:8080/events -d '{"name": "Yoga"}'
places: missing
```

Stop it with Ctrl-C. It finishes what it has begun, and says how many requests there were.

It does not remember Yoga yet. You could try to put the name into the List. Write `self.names.push("Yoga")` as the first line of `answer`:

<!-- try src/events.cns
-> http.Response {
        if request.is("GET"
=>
-> http.Response {
        self.names.push("Yoga")
        if request.is("GET"
-->
```
$ cns check
[E0306] Error: cannot change `self.names`
   ╭─[ src/events.cns:7:9 ]
   │
 6 │     fn answer(self, request: http.Request) -> http.Response {
   │               ──┬─
   │                 ╰─── a method only reads its value unless marked
 7 │         self.names.push("Yoga")
   │         ─────┬────
   │              ╰────── changed by this method
   │
   │ Help: write `mut self` to change the value it is called on
───╯
1 error
```

Here, `mut self` does not help either, as `http.Service` asks for an `answer` that only reads. There is a reason: the service answers many requests at
the same time, and all of them use the same `self`. If each could change it, they would get in each other's way. So what changes belongs somewhere
that is made for this. Take the line out again.

## 4. It remembers

SQLite is a database in a single file. It is a part of `cns`, so there is nothing to install. Replace everything in `src/events.cns`:

<!-- file src/events.cns -->
```
import std/http
import std/sql

// If something here has to change later, that is a new step at the end.
pub fn tables() -> List<Sql> {
    return [
        sql"create table events (id integer primary key, name text not null, places int not null) strict",
    ]
}

struct NewEvent: FromJson + ToJson {
    name: String
    places: Int
}

struct Event: sql.Row + ToJson {
    id: Int
    name: String
    places: Int
}

// Why somebody does not get what they have asked for.
enum Problem {
    Wrong(from String)
    NotFound(String)
    Database(from sql.Error)

    fn response(self) -> http.Response {
        return match self {
            Wrong(why) => http.text(400, why)
            NotFound(what) => http.text(404, "there is no ${what}")
            Database(error) => {
                // This is for whoever runs the service, and not for those who use it.
                print(error)
                return http.text(503, "try again later")
            }
        }
    }
}

pub struct Events: http.Service {
    db: sql.Database

    fn answer(self, request: http.Request) -> http.Response {
        return match self.route(request) {
            Ok(response) => response
            Err(problem) => problem.response()
        }
    }

    fn route(self, request: http.Request) -> Result<http.Response, Problem> {
        if request.is("GET", "/events") { return self.list() }
        if request.is("POST", "/events") { return self.add(request) }
        return Err(Problem.NotFound("such page"))
    }

    fn list(self) -> Result<http.Response, Problem> {
        let events: List<Event> = self.db.all(sql"select * from events order by id")?
        return Ok(http.json(200, events))
    }

    fn add(self, request: http.Request) -> Result<http.Response, Problem> {
        let event = read_event(request.body)?
        let id: Option<Int> = self.db.first(sql"
            insert into events (name, places) values (${event.name}, ${event.places}) returning id")?
        return Ok(http.json(201, id))
    }
}

fn read_event(body: String) -> Result<NewEvent, String> {
    let event: NewEvent = from_json(body.parse_json()?)?
    if event.name.trim() == "" { return Err("name: must not be empty") }
    if event.places < 1 { return Err("places: has to be at least 1") }
    return Ok(event)
}

fn new_service() -> Result<Events, sql.Error> { return Ok(Events { db: sql.memory(tables())? }) }

fn get(path: String) -> http.Request { return http.Request.new("GET", path) }

fn post<T: ToJson>(path: String, value: T) -> http.Request {
    return http.Request.new("POST", path).with_json(value)
}

// What the service answers, such as `404 there is no such page`.
fn ask(service: Events, request: http.Request) -> String {
    let response = service.answer(request)
    return "${response.status} ${response.body}"
}

test "an event is on the list" {
    let service = new_service()?
    assert(ask(service, get("/events")) == "200 []")
    assert(ask(service, post("/events", NewEvent { name: "Chess", places: 8 })) == "201 1")
    assert(ask(service, get("/events")) == "200 [{\"id\":1,\"name\":\"Chess\",\"places\":8}]")
}

test "an event needs places" {
    let service = new_service()?
    assert(ask(service, post("/events", ["name": "Chess"])) == "400 places: missing")
    assert(ask(service, get("/events")) == "200 []")
}
```

And everything in `src/main.cns`:

<!-- file src/main.cns -->
```
import std/http
import std/sql
import events

fn main() {
    match sql.open("signup.db", events.tables()) {
        Ok(db) => match http.serve(8080, events.Events { db: db }) {
            Ok(count) => print("answered ${count} requests")
            Err(why) => print("cannot start: ${why}")
        }
        Err(error) => print("cannot open signup.db: ${error}")
    }
}
```

This is a lot at once, so here is what is new:

**`tables` has the steps** that lead to the tables you need. The database remembers which ones it has had. `sql.open` does the others, and you will
see that in the next step.

**`sql"..."` is a query, and not a String.** What is in `${...}` goes to the database separately, as a value. So nobody can change the query by
sending a clever name. `sql.Row` lets a struct be made from a row, with each field from the column of the same name.

**`Problem` is an enum:** one of several cases, each with a value of its own if it needs one. `Result` and `Option` are enums too. `from` says where
`?` puts an error of another type. In `add`, the first `?` can get a String, which becomes `Wrong`, and the second one an `sql.Error`, which becomes
`Database`. So `route` and all that it calls only say what should happen, and `response` says once what comes of each problem.

**`post<T: ToJson>` takes any type** that has a form in JSON. The tests use it with a `NewEvent` and with a Map, `["name": "Chess"]`.

**`sql.memory` is a new, empty database** for each test.

<!-- run -->
```
$ cns test
events: an event is on the list ... ok
events: an event needs places ... ok
all 2 tests passed
```

The compiler also knows your tables. Write `order by nam` in `list`:

<!-- try src/events.cns
order by id
=>
order by nam
-->
```
$ cns check
[E0801] Error: this query does not work: there is no column `nam`
    ╭─[ src/events.cns:58:81 ]
    │
 58 │         let events: List<Event> = self.db.all(sql"select * from events order by nam")?
    │                                                                                 ─┬─
    │                                                                                  ╰─── did you mean `name`?
────╯
1 error
```

Change it back, and start the service:

<!-- serve -->
```
$ cns run
Listening on http://127.0.0.1:8080
```

<!-- run -->
```
$ curl localhost:8080/events -d '{"name": "Bread baking", "places": 2}'
1
$ curl localhost:8080/events
[{"id":1,"name":"Bread baking","places":2}]
```

Stop it, start it again, and ask once more. The bread is still there, in the file `signup.db`:

<!-- serve -->
```
$ cns run
Listening on http://127.0.0.1:8080
```

<!-- run -->
```
$ curl localhost:8080/events
[{"id":1,"name":"Bread baking","places":2}]
```

## 5. People sign up

`POST /events/1/guests` with `{"name": "Ann"}` should give Ann a place at the first event, and `GET /events/1/guests` should say who comes. There are
six changes, all in `src/events.cns`.

**The table.** Your `signup.db` has the first step already, so this is a second one, and the first stays as it is. Replace `tables`:

<!-- replace src/events.cns
pub fn tables
-->
```
pub fn tables() -> List<Sql> {
    return [
        sql"create table events (id integer primary key, name text not null, places int not null) strict",
        sql"
            create table guests (
                event int not null references events (id),
                name text not null,
                primary key (event, name)
            ) strict",
    ]
}
```

**What is sent.** This goes behind `struct Event`:

<!-- after src/events.cns
struct Event:
-->
```
struct Guest: FromJson + ToJson { name: String }
```

**One more problem,** for when all places are taken. Replace `Problem`:

<!-- replace src/events.cns
enum Problem
-->
```
enum Problem {
    Wrong(from String)
    NotFound(String)
    Taken(String)
    Database(from sql.Error)

    fn response(self) -> http.Response {
        return match self {
            Wrong(why) => http.text(400, why)
            NotFound(what) => http.text(404, "there is no ${what}")
            Taken(why) => http.text(409, why)
            Database(error) => {
                // This is for whoever runs the service, and not for those who use it.
                print(error)
                return http.text(503, "try again later")
            }
        }
    }
}
```

**The way there.** In `route`, these two lines go behind the one with `"POST", "/events"`. `_` stands for any part of the path, and `request.part(1)`
is what was there:

<!-- line src/events.cns
if request.is("POST", "/events")
-->
```
        if request.is("GET", "/events/_/guests") { return self.guests(number(request.part(1))?) }
        if request.is("POST", "/events/_/guests") { return self.sign_up(number(request.part(1))?, request) }
```

**The two methods.** They go behind `add`, inside of `Events`:

<!-- after src/events.cns
    fn add(
-->
```
    fn guests(self, event: Int) -> Result<http.Response, Problem> {
        let guests: List<String> = self.db.all(sql"select name from guests where event = ${event} order by name")?
        return Ok(http.json(200, guests))
    }

    fn sign_up(self, event: Int, request: http.Request) -> Result<http.Response, Problem> {
        let guest: Guest = from_json(request.body.parse_json()?)?
        if guest.name.trim() == "" { return Err(Problem.Wrong("name: must not be empty")) }

        let found: Option<Int> = self.db.first(sql"select places from events where id = ${event}")?
        let places = match found {
            Some(places) => places
            None => return Err(Problem.NotFound("event ${event}"))
        }
        let guests: List<String> = self.db.all(sql"select name from guests where event = ${event}")?
        if guests.len() >= places { return Err(Problem.Taken("all ${places} places are taken")) }
        self.db.run(sql"insert into guests (event, name) values (${event}, ${guest.name})")?
        return Ok(http.text(201, "${guest.name} has a place"))
    }
```

**The number of the event.** A part of the path is a String, and may be no number. This goes behind `read_event`:

<!-- after src/events.cns
fn read_event
-->
```
fn number(text: String) -> Result<Int, Problem> {
    return match text.parse_int() {
        Some(number) => Ok(number)
        None => Err(Problem.NotFound("event `${text}`"))
    }
}
```

`sign_up` does what you would do by hand. It looks how many places there are and who has one, says no if all are taken, and otherwise writes down the
name. Is that right? A test should tell. Put it at the end of the file:

<!-- end src/events.cns -->
```
test "an event has only so many places" {
    let service = new_service()?
    assert(ask(service, post("/events", NewEvent { name: "Chess", places: 2 })) == "201 1")
    assert(ask(service, post("/events/1/guests", Guest { name: "Ann" })) == "201 Ann has a place")
    assert(ask(service, post("/events/1/guests", Guest { name: "Bo" })) == "201 Bo has a place")
    assert(ask(service, post("/events/1/guests", Guest { name: "Cem" })) == "409 all 2 places are taken")
    assert(ask(service, get("/events/1/guests")) == "200 [\"Ann\",\"Bo\"]")
    assert(ask(service, post("/events/7/guests", Guest { name: "Ann" })) == "404 there is no event 7")
}
```

<!-- run -->
```
$ cns test
events: an event is on the list ... ok
events: an event needs places ... ok
events: an event has only so many places ... ok
all 3 tests passed
```

It also works with `curl`. Start the service again:

<!-- serve -->
```
$ cns run
Listening on http://127.0.0.1:8080
```

<!-- run -->
```
$ curl localhost:8080/events/1/guests -d '{"name": "Ann"}'
Ann has a place
$ curl localhost:8080/events/1/guests -d '{"name": "Bo"}'
Bo has a place
$ curl localhost:8080/events/1/guests -d '{"name": "Cem"}'
all 2 places are taken
$ curl localhost:8080/events/1/guests
["Ann","Bo"]
```

Many services go live like this.

If the compiler ever says that something of yours *was moved*: a struct, List or Map has one owner, and you have given it to somebody else.
`copy(value)` makes a second one. The [language reference](language.md#ownership) says more about that.

## 6. Two want the last place

So far, there was always only one request at a time. The next test starts the real service with one place that is left, and two guests who want it at
the same moment. Put this at the end of `src/events.cns`:

<!-- end src/events.cns -->
```
// A service with one event, which has a single place.
fn with_one_place() -> Result<Events, sql.Error> {
    var steps = tables()
    steps.push(sql"insert into events (name, places) values ('Chess', 1)")
    return Ok(Events { db: sql.memory(steps)? })
}

// Gives the status of the answer.
fn send(name: String) -> Result<Int, http.Error> {
    return Ok(http.post("http://localhost:8080/events/1/guests", Guest { name: name })?.status)
}

test "the last place goes to one of two" {
    let service = with_one_place()?
    scope {
        let server = spawn http.serve(8080, service)
        let both = [spawn send("Ann"), spawn send("Bo")].wait_all()
        assert(both[0]? != both[1]?)
        server.cancel()
    }
}
```

`spawn` starts a call as a *task*, which runs next to the others. Every task belongs to a `scope`, and the scope only ends when all of its tasks have.
`wait_all` gives what they returned. One guest should get a 201 and the other one a 409, so the two are different. As this is a test, `http.serve`
opens no port, and the requests never leave the program.

<!-- run -->
```
$ cns test
events: an event is on the list ... ok
events: an event needs places ... ok
events: an event has only so many places ... ok
events: the last place goes to one of two ... stopped with seed 1
[R0021] Stopped: `both[0]? != both[1]?` is false
  in test "the last place goes to one of two" (src/events.cns:170:9)
To repeat it, use: cns test --seed 1 "the last place goes to one of two"

1 of 4 tests was stopped
```

Both got the same answer. To see how, look at what `sign_up` knows when it decides. Write this line in front of `if guests.len() >= places`:

<!-- read -->
```
        print("${guest.name}: ${guests.len()} of ${places} places are taken")
```

What a test prints is shown if it was stopped:

<!-- try src/events.cns
        if guests.len() >= places
=>
        print("${guest.name}: ${guests.len()} of ${places} places are taken")
        if guests.len() >= places
-->
```
$ cns test "the last place"
events: the last place goes to one of two ... stopped with seed 1
Ann: 0 of 1 places are taken
Bo: 0 of 1 places are taken
[R0021] Stopped: `both[0]? != both[1]?` is false
  in test "the last place goes to one of two" (src/events.cns:171:9)
To repeat it, use: cns test --seed 1 "the last place goes to one of two"

1 of 1 test was stopped
```

There it is. The second request looks at the list before the first one has written a name on it. Both see a free place, and both take it. Each query
is right, but between two of them, somebody else can change everything.

**What is a seed?** A test with tasks does not run once, but 100 times, and each time the tasks take their turns in another order. The *seed* is the
number of such an order, and the same number always gives the same one. So a mistake that you have seen once is one that you can look at again, as
often as you like, with `cns test --seed 1`.

What helps is a *transaction*: several queries that count as one. While one of them changes something, the next has to wait. Take out the line with
`print`, and replace `sign_up`:

<!-- replace src/events.cns
    fn sign_up(
-->
```
    fn sign_up(self, event: Int, request: http.Request) -> Result<http.Response, Problem> {
        let guest: Guest = from_json(request.body.parse_json()?)?
        if guest.name.trim() == "" { return Err(Problem.Wrong("name: must not be empty")) }

        let change = self.db.begin()?
        let found: Option<Int> = change.first(sql"select places from events where id = ${event}")?
        let places = match found {
            Some(places) => places
            None => return Err(Problem.NotFound("event ${event}"))
        }
        let guests: List<String> = change.all(sql"select name from guests where event = ${event}")?
        if guests.len() >= places { return Err(Problem.Taken("all ${places} places are taken")) }
        change.run(sql"insert into guests (event, name) values (${event}, ${guest.name})")?
        change.commit()?
        return Ok(http.text(201, "${guest.name} has a place"))
    }
```

`begin` waits until nobody else has a transaction. From there on, all three queries go to `change` and not to `self.db`, also those that only look.
What they do is there for others after `commit`. If the function returns before that, nothing has happened. And if you forget the `commit`, that is an
error of the compiler.

<!-- run -->
```
$ cns test
events: an event is on the list ... ok
events: an event needs places ... ok
events: an event has only so many places ... ok
events: the last place goes to one of two ... ok
all 4 tests passed
$ cns test --seeds 1000 "the last place"
events: the last place goes to one of two ... ok
1 test passed
```

The second command tries 1,000 orders. This is no proof, as there can be an order that none of them had. But it is a lot more than anybody tries by
hand.

## 7. An answer gets lost

Somebody signs up on the train. The request arrives, and gets the last place. Then the train goes into a tunnel, and the answer never arrives. So they
do what everybody does, and try again.

What does your service say to that? With `with faults`, a test can find out. Some requests get lost then, some answers do, and the database sometimes
refuses. Put this at the end of the file:

<!-- end src/events.cns -->
```
// Tries again until there is an answer.
fn surely_send(name: String) -> Int {
    while true {
        if let Ok(status) = send(name) {
            if status != 503 { return status }
        }
    }
    return 0
}

test "who has the last place is told so" with faults {
    let service = with_one_place()?
    scope {
        let server = spawn http.serve(8080, service)
        assert(surely_send("Ann") == 201)
        server.cancel()
    }
}
```

`if let` is a `match` for when only one case matters. Ann is the only guest in this test, so there has to be a place:

<!-- run -->
```
$ cns test "who has"
events: who has the last place is told so ... stopped with seed 27
others were in the way: somebody else changes the same, which is a simulated fault
others were in the way: somebody else changes the same, which is a simulated fault
[R0021] Stopped: `surely_send("Ann") == 201` is false
  in test "who has the last place is told so" (src/events.cns:191:9)
This went wrong because of `with faults`:
  POST localhost:8080/events/1/guests, sent after 0.001s, arrives, but its answer gets lost
  `begin`, sent after 0.009s, is refused, as if others were in the way
  `select places from events where id = ?`, sent after 0.012s, is refused, as if others were in the way
To repeat it, use: cns test --seed 27 "who has the last place is told so"

1 of 1 test was stopped
```

This one is rare: 26 seeds went well. `cns` also says what had to go wrong for it. The first request arrives and gets the place, but its answer is
lost. Then the database refuses twice, which the service prints, and answers with a 503. The next request gets through, and hears that all places are
taken. The only one who has a place is Ann, who is asking.

So whoever is on the list already should just hear that again. In `sign_up`, the part from `if guests.len()` to `change.run` gets an `if` around it:

<!-- replace src/events.cns
    fn sign_up(
-->
```
    fn sign_up(self, event: Int, request: http.Request) -> Result<http.Response, Problem> {
        let guest: Guest = from_json(request.body.parse_json()?)?
        if guest.name.trim() == "" { return Err(Problem.Wrong("name: must not be empty")) }

        let change = self.db.begin()?
        let found: Option<Int> = change.first(sql"select places from events where id = ${event}")?
        let places = match found {
            Some(places) => places
            None => return Err(Problem.NotFound("event ${event}"))
        }
        let guests: List<String> = change.all(sql"select name from guests where event = ${event}")?
        // Whoever got no answer sends this again, and still has the place.
        if !guests.contains(guest.name) {
            if guests.len() >= places { return Err(Problem.Taken("all ${places} places are taken")) }
            change.run(sql"insert into guests (event, name) values (${event}, ${guest.name})")?
        }
        change.commit()?
        return Ok(http.text(201, "${guest.name} has a place"))
    }
```

<!-- run -->
```
$ cns test
events: an event is on the list ... ok
events: an event needs places ... ok
events: an event has only so many places ... ok
events: the last place goes to one of two ... ok
events: who has the last place is told so ... ok
all 5 tests passed
```

A test with `with faults` tries 1,000 seeds without being asked, as mistakes like this one are rare.

## 8. A program of its own

`cns run` is good while you work. For the computer that the service should run on, make a program that needs no `cns`. This takes a C compiler, such
as `gcc`. On Windows, that is [Zig](https://ziglang.org/download), and the program is called `signup.exe`:

<!-- run -->
```
$ cns build --native
wrote signup
```

`./signup` is the whole service in one file, with SQLite inside. What people sent is in `signup.db`, as before. It does the same as `cns run`, but is
faster.

Before you give a program to others, or use one of theirs, you can ask what it does with the world outside:

<!-- run -->
```
$ cns effects
signup    fs     main (src/main.cns:6:11) > sql.open
signup    net    main (src/main.cns:7:25) > http.serve
signup    sql    main (src/main.cns:6:11) > sql.open
```

It uses files, the network and a database, and next to each is the way there. If you use a package by somebody else, it may do none of this unless you
allow it.

## 9. Your turn

Ann cannot come after all. Let `DELETE /events/1/guests/Ann` take this name off the list, so that somebody else gets the place. What you need:

- one more line in `route`, and one more method;
- `self.db.run(...)` gives the number of rows that a query has changed. If it is 0, the name was not on the list;
- `http.Response.new(204)` is an answer without a text;
- a test, in which somebody gets the place that has become free. `http.Request.new("DELETE", path)` makes the request.

One query is enough here, so it needs no transaction.

<details>
<summary>A solution</summary>

In `route`:

<!-- line src/events.cns
if request.is("POST", "/events/_/guests")
-->
```
        if request.is("DELETE", "/events/_/guests/_") { return self.cancel(number(request.part(1))?, request.part(3)) }
```

Behind `sign_up`:

<!-- after src/events.cns
    fn sign_up(
-->
```
    fn cancel(self, event: Int, name: String) -> Result<http.Response, Problem> {
        let gone = self.db.run(sql"delete from guests where event = ${event} and name = ${name}")?
        if gone == 0 { return Err(Problem.NotFound("${name} on the list")) }
        return Ok(http.Response.new(204))
    }
```

At the end:

<!-- end src/events.cns -->
```
test "a place that nobody needs is free again" {
    let service = with_one_place()?
    assert(ask(service, post("/events/1/guests", Guest { name: "Ann" })) == "201 Ann has a place")
    assert(ask(service, post("/events/1/guests", Guest { name: "Bo" })) == "409 all 1 places are taken")
    assert(ask(service, http.Request.new("DELETE", "/events/1/guests/Ann")) == "204 ")
    assert(ask(service, http.Request.new("DELETE", "/events/1/guests/Ann")) == "404 there is no Ann on the list")
    assert(ask(service, post("/events/1/guests", Guest { name: "Bo" })) == "201 Bo has a place")
}
```

</details>

<!-- run -->
```
$ cns fmt --check
nothing to do
```

`cns fmt` writes all files in the usual form, with the same spaces everywhere. With `--check`, it only says which ones it would change.

## Where to go from here

- **Go on with this service.** `all 1 places are taken` is not good English. Somebody could want to see only events that have places left. And whoever
  cancels and gets no answer hears that they are not on the list when they try again. Is that a mistake, or is it fine? Two guests
  with the same name count as one, so a real service would need something better than a name, such as an e-mail address.
- [examples/rooms](../examples/rooms/src/main.cns) is a larger service that books rooms. People prove who they are there, and it has several files.
- [examples/stock](../examples/stock/src/shop_test.cns) tests a shop that breaks down again and again while people buy.
- The [language reference](language.md) has everything. For a service, the parts about [HTTP](language.md#http), [databases](language.md#databases)
  and [tests](language.md#tests) are the most useful ones.
