//! Programs with services that they send requests to: random ones, and some in which requests fail,
//! are late or are stopped.

use crate::common::Random;

/// Random services that ask each other, and clients that ask them. A request can only
/// go to a service that comes later, as they could wait for each other otherwise.
///
/// Lines with `// net` at the end are for programs that send the requests. Those with
/// `// direct` call the services as normal methods.
pub fn services(random: &mut Random) -> String {
    let count = 1 + random.below(4);
    let mut out = "import std/http\n".to_string();
    // Somebody to ask who comes after this service, with something in the path.
    let ask = |from: usize, random: &mut Random, value: &str| {
        let to = match from < count {
            true => from + random.below(count - from),
            // Some requests go to a port where nobody is.
            false => count,
        };
        let method = random.pick(&["GET", "GET", "POST", "PUT", "DELETE"]);
        let path = match random.below(6) {
            0 | 1 => format!("/one/${{http.encode({value})}}"),
            2 => format!("/more?a=1&b=${{http.encode({value})}}"),
            3 => format!("/both/{}/end#top", random.below(100)),
            4 => "".to_string(),
            _ => "/none?a".to_string(),
        };
        format!("ask({to}, \"{method}\", \"{path}\", {value})")
    };
    for i in 0..count {
        out += &format!("struct V{i}: http.Service {{\nn: Int\n");
        out += "fn answer(self, request: http.Request) -> http.Response {\n";
        out += &format!("sleep(Duration.milliseconds({}))\n", random.below(4));
        out += "if request.is(\"GET\", \"/one/_\") {\n";
        out += "return http.text(200, \"${self.n}<${request.part(1)}>${request.body}\")\n}\n";
        out += "if request.is(\"POST\", \"/one/_\") {\n";
        out += "return http.text(201, \"made\").with_header(\"X-Is\", request.body)\n}\n";
        out += "if request.is(\"GET\", \"/more\") {\n";
        out += "let b = match request.query(\"b\") { Some(b) => b, None => \"no b\" }\n";
        out += &match i + 1 < count {
            true => format!("return http.text(200, {})\n}}\n", ask(i + 1, random, "b")),
            false => "return http.text(200, b)\n}\n".to_string(),
        };
        out += "if request.is(\"GET\", \"/both/_/end\") {\nscope {\n";
        for name in ["left", "right"] {
            let call = match i + 1 < count {
                true => ask(i + 1, random, "request.part(1)"),
                false => "later(request.part(1))".to_string(),
            };
            out += &format!("let {name} = spawn {call}\n");
        }
        out += "return http.text(200, \"(${left.wait()} ${right.wait()})\")\n}\n}\n";
        out += "return http.text(404, \"${request.method} ${request.url}\")\n}\n}\n";
    }
    out += "fn later(text: String) -> String {
        sleep(Duration.milliseconds(2))
        return text
    }
    fn show(response: http.Response) -> String {
        let more = match response.header(\"x-is\") { Some(text) => text, None => \"-\" }
        return \"${response.status} ${more} ${response.body}\"
    }
    fn ask(to: Int, method: String, path: String, body: String) -> String {
        var request = http.Request.new(method, \"http://localhost:${8000 + to}${path}\")
        request.body = body
        match http.send(request, Duration.seconds(1_000_000)) { // net
            Ok(response) => return show(response) // net
            Err(error) => return \"${error}\" // net
        } // net
        request.url = arrived(path) // direct\n";
    for i in 0..count {
        out += &format!(
            "if to == {i} {{ return show(V{i} {{ n: {i}7 }}.answer(request)) }} // direct\n"
        );
    }
    out += &format!(
        "return \"nothing answers at localhost, port {}\" // direct\n}}\n",
        8000 + count
    );
    // Without what comes after `#`, and at least a slash.
    out += "fn arrived(path: String) -> String {
        let path = path.split(\"#\")[0]
        if path.starts_with(\"/\") { return path }
        return \"/${path}\"
    }\n";
    let clients = 1 + random.below(5);
    for i in 0..clients {
        out += &format!("fn client{i}() -> List<String> {{\nvar got: List<String> = []\n");
        for _ in 0..1 + random.below(3) {
            out += &format!("for i in 0..{} {{\n", 1 + random.below(3));
            let text = random.pick(&["i", "ü ${i}", "a/${i}", "", "%2F+&=?${i}"]);
            out += &format!("let text = \"{text}\"\n");
            let from = if random.percent(10) { count } else { 0 };
            out += &format!("got.push({})\n}}\n", ask(from, random, "text"));
        }
        out += "return got\n}\n";
    }
    out += "fn main() {\nscope {\n";
    for i in 0..count {
        out += &format!("var settings{i} = http.Settings.new({}) // net\n", 8000 + i);
        out += &format!("settings{i}.at_most = Duration.seconds(1_000_000) // net\n");
        // One at a time is slow, but changes nothing.
        out += &format!(
            "settings{i}.max_requests = {} // net\n",
            1 + random.below(4)
        );
        out += &format!(
            "let server{i} = spawn http.serve_with(settings{i}, V{i} {{ n: {i}7 }}) // net\n"
        );
    }
    let all: String = (0..clients)
        .map(|i| format!("spawn client{i}(), "))
        .collect();
    out += &format!("scope {{\nlet clients = [{all}]\n");
    out += "for got in clients.wait_all() {\nfor line in got { print(line) }\n}\n}\n";
    for i in 0..count {
        out += &format!("server{i}.cancel() // net\n");
    }
    out + "}\n}\n"
}

pub fn only(source: &str, wanted: &str) -> String {
    let lines = source
        .lines()
        .filter(|line| match line.rsplit_once(" // ") {
            Some((_, mark)) => mark == wanted,
            None => true,
        });
    lines.map(|line| format!("{line}\n")).collect()
}

/// Answers some requests, and fails in others, each in one of these ways.
pub const FAILING: &str = r#"import std/http

struct Shop: http.Service {
    channel: Channel<Int>

    fn answer(self, request: http.Request) -> http.Response {
        let number = number(request)
        let held = ["held ${number}", "by the request"]
        if request.is("GET", "/good") { return http.text(200, "${number} ${held.len()}") }
        if request.is("GET", "/slow") {
            sleep(Duration.milliseconds(number % 5))
            return http.text(200, "${number} ${held.len()}")
        }
        if request.is("GET", "/divide") { return http.text(200, "${1 / (held.len() - 2)}") }
        if request.is("GET", "/task") {
            scope {
                let waiting = spawn rest(1_000)
                let failing = spawn divide(held.len() - 2)
                return http.text(200, "${waiting.wait()} ${failing.wait()}")
            }
        }
        if request.is("GET", "/recursion") { return http.text(200, "${deeper(1)}") }
        if request.is("GET", "/forever") { while true { } }
        if request.is("GET", "/memory") {
            var all: List<String> = []
            while true { all.push("${all.len()} is a number") }
        }
        if request.is("GET", "/assert") { assert(held.len() == number + 3) }
        if request.is("GET", "/closed") {
            let closed: Channel<List<String>> = Channel.new(3)
            closed.send(copy(held))
            closed.close()
            closed.send(copy(held))
        }
        if request.is("GET", "/status") { return http.text(99, held[0]) }
        if request.is("GET", "/header") { return http.text(200, held[0]).with_header("a", "\n") }
        if request.is("GET", "/method") { return http.text(200, "${request.is("get", "/")}") }
        // The other one fails, but this one does not.
        if request.is("GET", "/other") { return http.text(200, "it says ${ask("divide", number)}") }
        if request.is("GET", "/while_asking") {
            scope {
                let asks = spawn ask("slow", 4)
                let more = spawn ask("divide", 4)
                sleep(Duration.microseconds(number * 300))
                return http.text(200, "${divide(0)} ${asks.wait()} ${more.wait()}")
            }
        }
        if request.is("GET", "/server") {
            scope {
                // Has a server of its own, and others wait for its answers.
                let server = spawn http.serve(9000 + number, Shop { channel: self.channel })
                let _ = spawn http.get("http://localhost:${9000 + number}/slow?n=3")
                let _ = spawn http.get("http://localhost:${9000 + number}/good?n=3")
                sleep(Duration.microseconds(number * 100))
                let _ = divide(0)
                server.cancel()
            }
        }
        if request.is("GET", "/channel") {
            scope {
                // Nobody ever sends something here.
                spawn receive(self.channel)
                spawn receive(self.channel)
                rest(1)
                let _ = divide(0)
            }
        }
        return http.text(404, "?")
    }
}

fn number(request: http.Request) -> Int {
    match request.query("n") {
        Some(n) => { match n.parse_int() { Some(n) => return n, None => { } } }
        None => { }
    }
    return 0
}

fn receive(channel: Channel<Int>) { let _ = channel.receive() }

fn rest(time: Int) -> Int {
    sleep(Duration.milliseconds(time))
    return time
}

fn divide(by: Int) -> Int { return 1 / by }

fn deeper(n: Int) -> Int { return deeper(n + 1) + 1 }

fn ask(what: String, number: Int) -> String {
    return match http.get("http://localhost:8080/${what}?n=${number}") {
        Ok(response) => "${response.status} ${response.body}"
        Err(error) => "${error}"
    }
}

fn main() {
    let channel: Channel<Int> = Channel.new(1)
    var settings = http.Settings.new(8080)
    settings.max_requests = MOST
    scope {
        let server = spawn http.serve_with(settings, Shop { channel: channel })
        scope {
            let clients = [CLIENTS]
            for got in clients.wait_all() { print(got) }
        }
        print(ask("good", 1))
        server.cancel()
    }
    // Nothing is left of all this.
    channel.send(1)
    match channel.receive() { Some(n) => print("end ${n}"), None => { } }
}
"#;

/// A server, one that asks it, and clients that ask both.
pub const WORLD: &str = r#"import std/http

struct Back: http.Service {
    name: String

    fn answer(self, request: http.Request) -> http.Response {
        var words: List<String> = []
        for i in 0..20 { words.push("${self.name} ${i}") }
        scope {
            let one = spawn nap(words.len())
            let two = spawn nap(3)
            return http.text(200, "${one.wait() + two.wait()}${request.body}")
        }
    }
}

struct Front: http.Service {
    name: String

    fn answer(self, request: http.Request) -> http.Response {
        scope {
            let one = spawn ask("8080/a", "${self.name}")
            let two = spawn ask("8080/b", "x")
            return http.text(201, "${one.wait()} ${two.wait()}")
        }
    }
}

fn nap(n: Int) -> Int {
    sleep(Duration.microseconds(n * 10))
    return n
}

fn ask(url: String, body: String) -> String {
    var request = http.Request.new("POST", "http://localhost:${url}")
    request.body = body
    return match http.send(request, Duration.seconds(1)) {
        Ok(response) => "${response.status} ${response.body}"
        Err(error) => "${error}"
    }
}

fn limit() -> Duration { return Time.now() - Time.from_unix(0) }
"#;

/// Goes with `WORLD`. Stops all of it after some time.
pub const STOPPED: &str = r#"
        fn world() -> List<String> {
            scope {
                let back = spawn http.serve(8080, Back { name: "back" })
                let front = spawn http.serve(8081, Front { name: "f" })
                var got: List<String> = []
                scope {
                    let clients = [spawn ask("8080/", "c"), spawn ask("8081/", ""), spawn ask("8082/", "")]
                    got = clients.wait_all()
                }
                front.cancel()
                back.cancel()
                return got
            }
        }
        fn main() {
            scope {
                let task = spawn world()
                match task.wait_at_most(limit()) {
                    Some(got) => { for line in got { print(line) } }
                    None => print("stopped")
                }
                // The port is free again, and only the new one gets this.
                let next = spawn http.serve(8080, Back { name: "next" })
                print(ask("8080/", "!"))
                next.cancel()
            }
        }"#;

/// Goes with `WORLD`. Gives each request only some time.
pub const LATE: &str = r#"
        fn main() {
            var settings = http.Settings.new(8080)
            settings.at_most = limit()
            settings.max_requests = 2
            scope {
                let back = spawn http.serve_with(settings, Back { name: "back" })
                settings.port = 8081
                settings.max_requests = 1_000
                let front = spawn http.serve_with(settings, Front { name: "f" })
                scope {
                    let clients = [
                        spawn ask("8080/", "1"), spawn ask("8080/", "2"), spawn ask("8080/", "3"),
                        spawn ask("8081/", ""),
                    ]
                    for got in clients.wait_all() { print(got) }
                }
                front.cancel()
                back.cancel()
            }
        }"#;

/// Services that use nearly everything while they answer. The first time that the clock shows says
/// how many bytes the program holds in the meantime, so that there is less for them.
pub const FULL: &str = r#"import std/http
import std/sql

struct Line: ToJson + FromJson { item: String, price: Decimal, notes: Option<List<String>> }

struct Row: sql.Row { id: Int, item: String, more: Option<Json> }

enum Held { Nothing, Text(String), Lines(List<Line>), Both(String, Map<String, List<Int>>) }

struct Shop: http.Service {
    db: sql.Database

    fn answer(self, request: http.Request) -> http.Response {
        return match work(self.db, request) {
            Ok(text) => http.json(200, [text]).with_header("X-Size", "${text.len()}")
            Err(error) => http.text(500, "${error}")
        }
    }
}

fn work(db: sql.Database, request: http.Request) -> Result<String, sql.Error> {
    let who = match request.query("who") { Some(who) => who, None => "nobody" }
    let text = "The cat of ${who} saw the DOG,${request.body} the dog saw ${who}é"
    let words = text.to_lower().replace("the ", "a ").split(" ")
    var places: Map<String, List<Int>> = [:]
    for i in 0..words.len() {
        if !places.has(words[i]) { places[words[i]] = [] }
        places[words[i]].push(i)
    }
    var names = places.keys()
    names.sort()
    names.insert(0, names.join("-").slice(1, 9))
    let _ = places.remove("saw")
    var lines: List<Line> = []
    for name, at in places {
        lines.push(Line { item: name, price: 1.10d * to_decimal(at[0]), notes: Some(["${name}!", "?"]) })
    }
    let json = to_json(lines)
    var held = [Held.Text("${json}"), Held.Lines(copy(lines)), Held.Both("${lines[0].price}", copy(places))]
    match "[${json}, ${json}]".parse_json() {
        Ok(twice) => {
            let read: Result<List<List<Line>>, String> = from_json(twice)
            match read { Ok(both) => { for one in both { held.push(Held.Lines(copy(one))) } }, Err(why) => { held.push(Held.Text(why)) } }
        }
        Err(_) => { held.push(Held.Nothing) }
    }
    let _ = File.append("log.txt", "${who}\n")
    let log = match File.read("log.txt") { Ok(text) => text, Err(error) => "${error}" }
    var sum = log.len() % 2
    let channel: Channel<List<String>> = Channel.new(1)
    scope {
        let counts = [spawn count(copy(lines), names[0]), spawn count([], "none")]
        spawn send(channel, names)
        for parts in channel { sum += parts.len() }
        for count in counts.wait_all() { sum += count }
    }
    let change = db.begin()?
    change.run(sql"insert into sales (item, more) values (${text}, ${json})")?
    let rows: List<Row> = change.all(sql"select id, item, more from sales order by id desc limit 3")?
    change.commit()?
    return Ok("${held.len()} ${sum} ${rows.len()} ${http.encode(rows[0].item)}")
}

fn count(lines: List<Line>, name: String) -> Int {
    var texts: List<String> = []
    for line in lines { texts.push("${name} ${line.item}") }
    sleep(Duration.microseconds(texts.len()))
    return texts.join(", ").len()
}

fn send(to: Channel<List<String>>, names: List<String>) {
    for name in names { to.send(["${name}.", name]) }
    to.close()
}

fn ask(who: String) -> String {
    var request = http.Request.new("POST", "http://localhost:8080/?who=${http.encode(who)}")
    request.body = " and"
    request.headers.push(http.Header { name: "X-Who", value: who })
    return match http.send(request, Duration.seconds(10)) {
        Ok(got) => "${got.status} ${got.body}"
        Err(error) => "${error}"
    }
}

fn some(name: String) -> List<String> {
    var got: List<String> = []
    for i in 0..3 { got.push(ask("${name}${i}")) }
    return got
}

fn full(size: Int) -> List<String> {
    var kilobyte = "0123456789abcdef"
    while kilobyte.len() < 1024 { kilobyte += kilobyte }
    var all: List<String> = []
    for i in 0..size / 1024 { all.push("${i % 10}${kilobyte}") }
    all.push(kilobyte.slice(0, size % 1024) + "!")
    return all
}

fn main() {
    let all = full((Time.now() - Time.from_unix(0)).in_microseconds())
    let tables = [sql"create table sales (id integer primary key, item text not null, more text) strict"]
    let db = match sql.memory(tables) { Ok(db) => db, Err(error) => { print(error); return } }
    scope {
        let server = spawn http.serve(8080, Shop { db: db })
        scope {
            for got in [spawn some("a"), spawn some("b")].wait_all() { for line in got { print(line) } }
        }
        server.cancel()
    }
    print("end ${all.len()}")
}
"#;

/// Requests that change a database, and end in all kinds of ways while they do. Each has only some
/// time.
pub const SALES: &str = r#"import std/http
import std/sql

struct Shop: http.Service {
    db: sql.Database

    fn answer(self, request: http.Request) -> http.Response {
        return match sell(self.db, request) {
            Ok(count) => http.text(200, "${count}")
            Err(error) => http.text(409, "${error}")
        }
    }
}

fn sell(db: sql.Database, request: http.Request) -> Result<Int, sql.Error> {
    if request.is("GET", "/holds") {
        scope {
            let begun: Channel<Bool> = Channel.new(1)
            let holds = spawn hold(db, begun)
            let _ = begun.receive()
            return Ok(divide(0) + holds.wait()?)
        }
    }
    let change = db.begin()?
    change.run(sql"insert into sales values (1)")?
    if request.is("GET", "/sleep") { sleep(Duration.microseconds(200)) }
    if request.is("GET", "/end") { return Ok(0) }
    if request.is("GET", "/fail") { assert(change.run(sql"insert into sales values (2)")? == 0) }
    if request.is("GET", "/wrong") { change.run(unseen(sql"insert into sales values ('x')"))? }
    if request.is("GET", "/tasks") {
        scope {
            let more = spawn add(db)
            let fails = spawn divide(more.wait() - 1)
            sleep(Duration.microseconds(fails.wait()))
        }
    }
    return change.commit()
}

fn add(db: sql.Database) -> Int {
    return match db.run(sql"insert into others values (1)") { Ok(count) => count, Err(_) => 1 }
}

// The compiler would reject a query that it knows.
fn unseen(query: take Sql) -> Sql { return query }

// Is stopped before that ends.
fn hold(db: sql.Database, begun: Channel<Bool>) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"insert into others values (3)")?
    begun.send(true)
    sleep(Duration.seconds(100))
    return change.commit()
}

fn divide(by: Int) -> Int { return 1 / by }

fn get(path: String) -> String {
    return match http.get("http://localhost:8080/${path}") {
        Ok(got) => "${path} ${got.status} ${got.body}"
        Err(error) => "${path} ${error}"
    }
}

fn count(db: sql.Database, table: Sql) -> Result<Int, sql.Error> {
    let count: Option<Int> = db.first(sql"select count(*) from ${table}")?
    return Ok(match count { Some(count) => count, None => 0 })
}

fn show(result: Result<Int, sql.Error>) {
    match result { Ok(count) => print(count), Err(error) => print(error) }
}

fn main() {
    let tables = [sql"create table sales (n int not null) strict", sql"create table others (n int not null) strict"]
    let db = match sql.open("a.db", tables) { Ok(db) => db, Err(error) => { print(error); return } }
    var settings = http.Settings.new(8080)
    settings.at_most = Time.now() - Time.from_unix(0)
    scope {
        let server = spawn http.serve_with(settings, Shop { db: db })
        scope {
            let asks = [CLIENTS]
            for got in asks.wait_all() { print(got) }
        }
        server.cancel()
    }
    show(count(db, sql"sales"))
    show(count(db, sql"others"))
}
"#;

/// Before each step of this service, there is only a certain number of bytes left. For each run, that
/// is a few more, and the clock says which run it is.
pub const EXACT: &str = r#"import std/http
import std/sql

struct Row: sql.Row { id: Int, item: String, more: String }

// Needs no memory for its answers, except for what is on its way.
struct Other: http.Service {
    headers: List<http.Header>
    text: String

    fn answer(self, request: http.Request) -> http.Response {
        if request.is("GET", "/headers") { return http.Response { status: 200, headers: copy(self.headers), body: "" } }
        if request.is("GET", "/text") { return http.Response { status: 200, headers: [], body: self.text } }
        return http.Response { status: 200, headers: [], body: "" }
    }
}

struct Shop: http.Service {
    db: sql.Database
    headers: List<http.Header>
    text: String

    fn answer(self, request: http.Request) -> http.Response {
        var places: Map<String, Int> = [:]
        if request.is("GET", "/remove") { places = many(100) }
        let names = places.keys()
        let size = size(request)
        var taken: List<String> = []
        for _ in 0..size / 1_024 { taken.push(self.text.slice(0, 1_000)) }
        let last = self.text.slice(0, size % 1_024)

        var is_right = false
        if request.is("GET", "/headers") { is_right = get("headers") == 33 }
        if request.is("GET", "/text") { is_right = get("text") == 20_000 }
        if request.is("GET", "/send") { is_right = send(self.headers) == 200 }
        if request.is("GET", "/rows") { is_right = is_done(rows(self.db)) }
        if request.is("GET", "/change") { is_right = is_done(change(self.db)) }
        if request.is("GET", "/begin") { is_right = is_done(begin(self.db)) }
        if request.is("GET", "/map") { is_right = many(100).len() == 100 }
        if request.is("GET", "/remove") { is_right = removed(places, names) == 1 }
        return http.text(200, "${is_right} ${taken.len() * 1_024 + last.len() == size}")
    }
}

fn size(request: http.Request) -> Int {
    match request.query("size") {
        Some(size) => { match size.parse_int() { Some(size) => return size, None => { } } }
        None => { }
    }
    return 0
}

fn get(path: String) -> Int {
    return match http.get("http://localhost:8081/${path}") {
        Ok(got) => got.headers.len() + got.body.len()
        Err(_) => 0
    }
}

fn send(headers: List<http.Header>) -> Int {
    var request = http.Request.new("GET", "http://localhost:8081/nothing")
    request.headers = copy(headers)
    return match http.send(request, Duration.seconds(30)) { Ok(got) => got.status, Err(_) => 0 }
}

fn is_done(result: Result<Bool, sql.Error>) -> Bool {
    return match result { Ok(is_done) => is_done, Err(_) => false }
}

fn rows(db: sql.Database) -> Result<Bool, sql.Error> {
    let rows: List<Row> = db.all(sql"select id, item, more from sales")?
    return Ok(rows.len() == 100)
}

fn change(db: sql.Database) -> Result<Bool, sql.Error> {
    let change = db.begin()?
    let rows: List<Row> = change.all(sql"update sales set item = 'coffee' returning id, item, more")?
    change.commit()?
    return Ok(rows.len() == 100)
}

fn begin(db: sql.Database) -> Result<Bool, sql.Error> {
    return Ok(db.begin()?.commit()? == 0)
}

fn many(count: Int) -> Map<String, Int> {
    var places: Map<String, Int> = [:]
    for i in 0..count { places["${i}"] = i }
    return places
}

// Always works, however little memory there is.
fn removed(places: take Map<String, Int>, names: List<String>) -> Int {
    var rest = places
    for name in names { if name != "5" { let _ = rest.remove(name) } }
    return rest.len()
}

fn ask(path: String, size: Int) {
    match http.get("http://localhost:8080/${path}?size=${size}") {
        Ok(got) => print("${got.status} ${got.body}")
        Err(error) => print(error)
    }
}

fn main() {
    let run = (Time.now() - Time.from_unix(0)).in_microseconds()
    var text = "0123456789abcdef"
    while text.len() < 20_000 { text += text }
    text = text.slice(0, 20_000)
    var headers = [http.Header { name: "X-Small", value: "?" }]
    while headers.len() < 33 { headers.push(copy(headers[0])) }
    let tables = [
        sql"create table sales (id integer primary key, item text not null, more text not null) strict",
        sql"
            insert into sales (item, more) with recursive n(i) as (select 1 union all select i + 1 from n where i < 100)
            select 'tea', 'number ' || i from n",
        sql"update sales set more = hex(zeroblob(6000)) where id in (1, 50)"
    ]
    let db = match sql.memory(tables) { Ok(db) => db, Err(error) => { print(error); return } }
    scope {
        let other = spawn http.serve(8081, Other { headers: copy(headers), text: text })
        let shop = spawn http.serve(8080, Shop { db: db, headers: headers, text: text })
        // At first, not even this much fits.
        let most = 1_002_600
        ask("headers", most - run * 20)
        ask("text", most - run * 60)
        ask("send", most - run * 20)
        ask("rows", most - run * 80)
        ask("change", most - run * 80)
        ask("begin", most - run * 2)
        ask("map", most - run * 16)
        // This one has a Map and a List before that.
        ask("remove", most - 7_000 - run * 8)
        // Nobody still has a transaction.
        ask("change", 0)
        shop.cancel()
        other.cancel()
    }
    print("end")
}
"#;
