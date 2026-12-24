//! Runs services and those who send them requests in one program, with many orders
//! of the tasks in it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use cns_bytecode::{
    ArgsIdx, Collection, CollectionIdx, Files, FuncIdx, Function, Instr, Module, Native, Reg, Ty,
    VerifiedModule,
};
use cns_vm::{
    Clock, Event, Host, Limits, Listen, Network, NoDisk, Outgoing, Response, SendError,
    SimulatedClock, SimulatedNetwork, Trap, TrapKind,
};

/// A small deterministic random generator (xorshift), so failures reproduce.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn percent(&mut self, n: usize) -> bool {
        self.below(100) < n
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

fn compile(source: &str) -> VerifiedModule {
    let (tree, diags) = cns_syntax::parse(source);
    assert!(diags.is_empty(), "{diags:?}\n{source}");
    let program = cns_sema::check(&tree);
    let program = program.unwrap_or_else(|diags| panic!("{diags:?}\n{source}"));
    let module = cns_ir::compile(&program, &tree.sources).unwrap();
    cns_bytecode::verify(module).unwrap()
}

/// How a program ended.
struct Ended {
    out: String,
    trap: Option<Trap>,
    /// The errors that only ended a request.
    failed: Vec<Trap>,
}

/// Debug builds of the VM check at the end of a program that all memory was freed,
/// and that no task and no request is left. So each run here is a test of that too.
fn run(module: &VerifiedModule, limits: &Limits, seed: Option<u64>, clock: &dyn Clock) -> Ended {
    run_with(module, limits, seed, clock, &SimulatedNetwork::default())
}

fn run_with(
    module: &VerifiedModule,
    limits: &Limits,
    seed: Option<u64>,
    clock: &dyn Clock,
    network: &dyn Network,
) -> Ended {
    let mut out = Vec::new();
    let mut failed = Vec::new();
    let mut keep = |trap: &Trap| {
        failed.push(Trap {
            kind: TrapKind::NotTrue(trap.kind.code().to_string()),
            trace: Vec::new(),
            waiting: Vec::new(),
            request: trap.request.clone(),
            listening: trap.listening,
        });
    };
    let host = Host {
        out: &mut out,
        clock,
        disk: &NoDisk,
        databases: std::rc::Rc::new(cns_vm::NoDatabases),
        network,
        failed: Some(&mut keep),
        seed,
    };
    let trap = cns_vm::run(module, limits, host).err();
    let out = String::from_utf8(out).unwrap();
    Ended { out, trap, failed }
}

/// Runs `test` for each number up to `count`, spread over the available cores, and
/// returns the sum of the results. Each gets a random generator of its own.
fn for_many(count: usize, test: impl Fn(Random) -> usize + Sync) -> usize {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let some = |thread: usize| -> usize {
        let numbers = (thread..count).step_by(threads);
        // Spread out, as the first numbers for similar seeds are similar.
        let seeds = numbers.map(|n| (n as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        seeds.map(|seed| test(Random(seed))).sum()
    };
    std::thread::scope(|scope| {
        let some = &some;
        let all: Vec<_> = (0..threads).map(|i| scope.spawn(move || some(i))).collect();
        all.into_iter().map(|thread| thread.join().unwrap()).sum()
    })
}

/// Random services that ask each other, and clients that ask them. A request can only
/// go to a service that comes later, as they could wait for each other otherwise.
///
/// Lines with `// net` at the end are for programs that send the requests. Those with
/// `// direct` call the services as normal methods.
fn services(random: &mut Random) -> String {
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

fn only(source: &str, wanted: &str) -> String {
    let lines = source
        .lines()
        .filter(|line| match line.rsplit_once(" // ") {
            Some((_, mark)) => mark == wanted,
            None => true,
        });
    lines.map(|line| format!("{line}\n")).collect()
}

#[test]
fn every_order_gives_the_same_answers() {
    let limits = &Limits::default();
    let requests = for_many(400, |mut random| {
        let source = services(&mut random);
        let direct = compile(&only(&source, "direct"));
        let wanted = run(&direct, limits, None, &SimulatedClock::new(0));
        assert!(wanted.trap.is_none(), "{:?}\n{source}", wanted.trap);
        let module = compile(&only(&source, "net"));
        for seed in [None].into_iter().chain((0..12).map(Some)) {
            let found = run(&module, limits, seed, &SimulatedClock::new(0));
            assert!(found.trap.is_none(), "{seed:?} {:?}\n{source}", found.trap);
            assert!(found.failed.is_empty(), "{:?}\n{source}", found.failed);
            assert_eq!(found.out, wanted.out, "{seed:?}\n{source}");
        }
        wanted.out.lines().count()
    });
    assert!(requests > 2_000, "only {requests} requests were sent");
}

/// If a request goes wrong, who sent it is told so. Everything else is as it was.
#[test]
fn faults_only_change_answers() {
    let limits = &Limits::default();
    let fault = "simulated fault";
    let faults = for_many(400, |mut random| {
        let source = services(&mut random);
        let module = compile(&only(&source, "net"));
        let wanted = run(&module, limits, None, &SimulatedClock::new(0));
        let mut faults = 0;
        for seed in 0..12 {
            let run = || {
                let network = SimulatedNetwork::with_faults(seed);
                let clock = &SimulatedClock::new(0);
                let ended = run_with(&module, limits, Some(seed), clock, &network);
                assert!(ended.trap.is_none(), "{seed:?} {:?}\n{source}", ended.trap);
                assert!(ended.failed.is_empty(), "{:?}\n{source}", ended.failed);
                (ended.out, network.faults())
            };
            let (out, lines) = run();
            assert_eq!(out.lines().count(), wanted.out.lines().count(), "{source}");
            for (found, wanted) in out.lines().zip(wanted.out.lines()) {
                let is_right = found == wanted || found.contains(fault);
                assert!(is_right, "{seed}: {found}, not {wanted}\n{source}");
            }
            // Those that were only late are in the list, but not in the output.
            assert!(!out.contains(fault) || !lines.is_empty(), "{source}");
            faults += out.matches(fault).count();
            assert_eq!(run(), (out, lines), "{seed}\n{source}");
        }
        faults
    });
    assert!(faults > 1_500, "there were only {faults} faults");
}

/// Answers some requests, and fails in others, each in one of these ways.
const FAILING: &str = r#"import std/http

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

#[test]
fn an_error_ends_only_its_request() {
    // What is asked, the codes of the errors that this leads to, and the answer.
    let kinds: &[(&str, &[&str], &str)] = &[
        ("good", &[], "200 N 2"),
        ("good", &[], "200 N 2"),
        ("slow", &[], "200 N 2"),
        ("slow", &[], "200 N 2"),
        ("none", &[], "404 ?"),
        ("divide", &["R0002"], "500 "),
        ("task", &["R0002"], "500 "),
        ("assert", &["R0021"], "500 "),
        ("closed", &["R0018"], "500 "),
        ("status", &["R0022"], "500 "),
        ("header", &["R0022"], "500 "),
        ("method", &["R0022"], "500 "),
        ("other", &["R0002"], "200 it says 500 "),
        // The errors of the one that it asks are not counted.
        ("while_asking", &["R0002"], "500 "),
        ("server", &["R0002"], "500 "),
        ("channel", &["R0002"], "500 "),
    ];
    let limits = Limits::default();
    let errors = for_many(150, |mut random| {
        let mut clients = String::new();
        let mut wanted = String::new();
        let mut codes: BTreeMap<(String, String), usize> = BTreeMap::new();
        for number in 0..5 + random.below(25) {
            let (name, errors, answer) = random.pick(kinds);
            clients += &format!("spawn ask(\"{name}\", {number}), ");
            wanted += &format!("{}\n", answer.replace('N', &number.to_string()));
            for code in errors {
                let name = if name == "other" { "divide" } else { name };
                *codes.entry((name.into(), code.to_string())).or_default() += 1;
            }
        }
        wanted += "200 1 2\nend 1\n";
        // Those that ask others need them to be answered at the same time.
        let source = FAILING.replace("CLIENTS", &clients);
        let source = source.replace("MOST", "100");
        let module = compile(&source);
        let mut count = 0;
        for seed in [None]
            .into_iter()
            .chain((0..25).map(|_| Some(random.next())))
        {
            let found = run(&module, &limits, seed, &SimulatedClock::new(0));
            assert!(found.trap.is_none(), "{seed:?} {:?}\n{source}", found.trap);
            assert_eq!(found.out, wanted, "{seed:?}\n{source}");
            count += found.failed.len();
            let mut failed: BTreeMap<(String, String), usize> = BTreeMap::new();
            for trap in &found.failed {
                let request = trap.request.as_deref().unwrap();
                let name = request.strip_prefix("GET /").unwrap();
                let TrapKind::NotTrue(code) = &trap.kind else {
                    unreachable!()
                };
                *failed.entry((name.into(), code.clone())).or_default() += 1;
            }
            // `while_asking` may or may not get to the one that it asks.
            let divide = &("divide".to_string(), "R0002".to_string());
            let (more, less) = (failed.remove(divide), codes.get(divide).copied());
            assert!(more.unwrap_or(0) >= less.unwrap_or(0));
            let mut codes = codes.clone();
            codes.remove(divide);
            assert_eq!(failed, codes, "{seed:?}\n{source}");
        }
        count
    });
    assert!(errors > 10_000, "only {errors} requests failed");
}

/// All tasks share the memory and the calls that there can be. So a request that needs
/// too much of them can make others fail, but only until it is stopped itself.
#[test]
fn what_is_shared_can_run_out() {
    let limits = Limits {
        max_calls: 300,
        max_memory: 100_000,
        ..Limits::default()
    };
    let went_on = for_many(1_000, |mut random| {
        let kinds = ["good", "slow", "recursion", "memory"];
        let asked: Vec<&str> = (0..12).map(|_| random.pick(&kinds)).collect();
        let clients = asked.iter().enumerate();
        let clients: String = clients
            .map(|(i, what)| format!("spawn ask(\"{what}\", {i}), "))
            .collect();
        let source = FAILING.replace("CLIENTS", &clients);
        let module = compile(&source.replace("MOST", "100"));
        let mut went_on = 0;
        for seed in [None, Some(random.next()), Some(random.next())] {
            let found = run(&module, &limits, seed, &SimulatedClock::new(0));
            if let Some(trap) = found.trap {
                // It was not in a request that this happened.
                assert!(trap.request.is_none(), "{trap:?}");
                assert!(["R0003", "R0010"].contains(&trap.kind.code()), "{trap:?}");
                continue;
            }
            let lines: Vec<&str> = found.out.lines().collect();
            assert_eq!(lines[asked.len()..], ["200 1 2", "end 1"], "{seed:?}");
            for (i, (line, what)) in lines.iter().zip(&asked).enumerate() {
                let is_right = ["good", "slow"].contains(what) && *line == format!("200 {i} 2");
                assert!(is_right || *line == "500 ", "{seed:?} {i} {what} {line}");
            }
            let bad = asked
                .iter()
                .filter(|what| ["recursion", "memory"].contains(what));
            let stopped = lines.iter().filter(|line| **line == "500 ").count();
            assert_eq!(found.failed.len(), stopped);
            went_on += usize::from(stopped >= bad.count() && stopped > 0);
        }
        went_on
    });
    assert!(went_on > 1_000, "only {went_on} programs went on");
}

/// The budget is for all tasks together, so none of them could go on.
#[test]
fn a_spent_budget_stops_the_program() {
    let source = FAILING.replace("MOST", "100").replace(
        "CLIENTS",
        "spawn ask(\"good\", 1), spawn ask(\"forever\", 2), spawn ask(\"slow\", 3)",
    );
    let module = compile(&source);
    let limits = Limits {
        budget: Some(50_000),
        ..Limits::default()
    };
    for seed in [None].into_iter().chain((0..20).map(Some)) {
        let found = run(&module, &limits, seed, &SimulatedClock::new(0));
        let trap = found.trap.unwrap();
        assert_eq!(trap.kind.code(), "R0006");
        assert_eq!(trap.request.as_deref(), Some("GET /forever"));
        assert!(found.failed.is_empty(), "{:?}", found.failed);
    }
}

/// A server needs a task for each request. As long as some requests are not done, it
/// waits for one of them to end if there can be no more tasks.
#[test]
fn a_server_waits_if_there_are_too_many_tasks() {
    let asked = ["good", "slow", "divide", "slow", "other", "good"];
    let clients = asked.iter().enumerate();
    let clients: String = clients
        .map(|(i, what)| format!("spawn ask(\"{what}\", {i}), "))
        .collect();
    let source = FAILING.replace("CLIENTS", &clients);
    let module = compile(&source.replace("MOST", "100"));
    let wanted = "200 0 2\n200 1 2\n500 \n200 3 2\n200 it says 500 \n200 5 2\n200 1 2\nend 1\n";
    // One is the server, and `other` needs two at the same time.
    let least = 1 + asked.len() + 2;
    for max_tasks in least..least + 6 {
        let limits = Limits {
            max_tasks,
            ..Limits::default()
        };
        for seed in [None].into_iter().chain((0..200).map(Some)) {
            let found = run(&module, &limits, seed, &SimulatedClock::new(0));
            assert!(
                found.trap.is_none(),
                "{max_tasks} {seed:?} {:?}",
                found.trap
            );
            assert_eq!(found.out, wanted, "{max_tasks} {seed:?}");
        }
    }
    // Without a task for even one request, waiting would be of no use.
    let limits = Limits {
        max_tasks: 1 + asked.len(),
        ..Limits::default()
    };
    let trap = run(&module, &limits, None, &SimulatedClock::new(0)).trap;
    assert_eq!(trap.unwrap().kind.code(), "R0019");
}

/// Each look at this clock moves it. The VM looks before each turn if somebody
/// waits for something, so a limit of `n` ends at about the n-th turn.
struct CountingClock {
    looks: Cell<i64>,
    limit: i64,
}

impl Clock for CountingClock {
    fn now(&self) -> i64 {
        self.limit
    }

    fn elapsed(&self) -> i64 {
        self.looks.set(self.looks.get() + 1);
        self.looks.get()
    }

    fn wait_until(&self, elapsed: i64) {
        self.looks.set(elapsed.max(self.looks.get()));
    }
}

/// A server, one that asks it, and clients that ask both.
const WORLD: &str = r#"import std/http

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
const STOPPED: &str = r#"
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

#[test]
fn servers_and_clients_can_be_stopped_at_every_turn() {
    let source = WORLD.to_string() + STOPPED;
    let module = compile(&source);
    let limits = Limits {
        max_tasks: 30,
        max_memory: 200_000,
        ..Limits::default()
    };
    let done = "200 23c\n201 200 23f 200 23x\nnothing answers at localhost, port 8082\n200 23!\n";
    let stopped = for_many(150, |mut random| {
        let seed = random.next();
        let (mut limit, mut stopped) = (0, 0);
        loop {
            let clock = CountingClock {
                looks: Cell::new(0),
                limit,
            };
            let ended = run(&module, &limits, Some(seed), &clock);
            assert!(ended.trap.is_none(), "{seed} {limit} {:?}", ended.trap);
            assert!(ended.failed.is_empty(), "{seed} {limit} {:?}", ended.failed);
            match ended.out.as_str() {
                "stopped\n200 23!\n" => stopped += 1,
                out => {
                    assert_eq!(out, done, "{seed} {limit}");
                    return stopped;
                }
            }
            // Much of the time everybody only waits.
            limit += 1 + random.below(25) as i64;
        }
    });
    assert!(stopped > 10_000, "only stopped {stopped} times");
}

/// The same if requests go wrong at the same time. Some of them arrive when all those who
/// wanted something are gone.
#[test]
fn programs_with_faults_can_be_stopped_at_every_turn() {
    let module = compile(&(WORLD.to_string() + STOPPED));
    let limits = Limits {
        max_tasks: 30,
        max_memory: 200_000,
        ..Limits::default()
    };
    let stopped = for_many(300, |mut random| {
        let seed = random.next();
        let (mut limit, mut stopped) = (0, 0);
        loop {
            let clock = CountingClock {
                looks: Cell::new(0),
                limit,
            };
            let network = SimulatedNetwork::with_faults(seed);
            let ended = run_with(&module, &limits, Some(seed), &clock, &network);
            assert!(ended.trap.is_none(), "{seed} {limit} {:?}", ended.trap);
            assert!(ended.failed.is_empty(), "{seed} {limit} {:?}", ended.failed);
            let (first, last) = ended.out.trim_end().rsplit_once('\n').unwrap();
            let is_fault = ["simulated fault", "within 1s"].map(|text| last.ends_with(text));
            assert!(last == "200 23!" || is_fault.contains(&true), "{last}");
            if first != "stopped" {
                assert_eq!(first.lines().count(), 3, "{seed} {limit} {first}");
                return stopped;
            }
            stopped += 1;
            // Some answers are a minute late.
            limit += 1 + random.below(25) as i64 + limit / 20;
        }
    });
    assert!(stopped > 10_000, "only stopped {stopped} times");
}

#[test]
fn a_request_can_be_late_at_every_turn() {
    let source = WORLD.to_string()
        + r#"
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
    let module = compile(&source);
    let limits = Limits {
        max_tasks: 40,
        max_memory: 200_000,
        ..Limits::default()
    };
    let late = for_many(150, |mut random| {
        let seed = random.next();
        let (mut limit, mut late) = (0, 0);
        loop {
            let clock = CountingClock {
                looks: Cell::new(0),
                limit,
            };
            let ended = run(&module, &limits, Some(seed), &clock);
            assert!(ended.trap.is_none(), "{seed} {limit} {:?}", ended.trap);
            assert!(ended.failed.is_empty(), "{seed} {limit} {:?}", ended.failed);
            let lines: Vec<&str> = ended.out.lines().collect();
            assert_eq!(lines.len(), 4, "{seed} {limit} {lines:?}");
            let mut all = true;
            for (i, line) in lines.iter().enumerate() {
                let is_late = *line == "503 ";
                all &= !is_late;
                late += usize::from(is_late);
                match i {
                    3 => {
                        let parts = ["200 23f", "200 23x", "503 "];
                        let mut both = parts.iter().flat_map(|a| parts.map(|b| (a, b)));
                        let is_right = both.any(|(a, b)| *line == format!("201 {a} {b}"));
                        assert!(is_late || is_right, "{seed} {limit} {line}");
                        all &= !line.contains("503");
                    }
                    _ => {
                        let right = format!("200 23{}", i + 1);
                        assert!(is_late || *line == right, "{seed} {limit} {line}");
                    }
                }
            }
            if all {
                return late;
            }
            limit += 1 + random.below(25) as i64;
        }
    });
    assert!(late > 10_000, "only {late} requests were late");
}

/// A network in which somebody wants the program to stop at a certain time.
struct StoppingNetwork {
    inner: SimulatedNetwork,
    time: i64,
    servers: RefCell<Vec<u64>>,
    has_stopped: Cell<bool>,
}

impl StoppingNetwork {
    /// The status for requests that come too late.
    const LATE: u16 = 599;
}

impl Network for StoppingNetwork {
    fn listen(&self, server: u64, at: Listen) -> Result<(), String> {
        self.servers.borrow_mut().push(server);
        self.inner.listen(server, at)
    }

    fn close(&self, server: u64) {
        self.inner.close(server);
    }

    fn respond(&self, id: u64, response: Response) {
        self.inner.respond(id, response);
    }

    fn send(&self, id: u64, request: Outgoing, now: i64) -> Result<(), SendError> {
        self.inner.send(id, request, now)
    }

    fn hang_up(&self, id: u64) -> bool {
        self.inner.hang_up(id)
    }

    fn poll(&self, now: i64) -> Option<Event> {
        if now >= self.time {
            self.has_stopped.set(true);
            if let Some(server) = self.servers.borrow_mut().pop() {
                return Some(Event::Stopped(server));
            }
        }
        loop {
            match self.inner.poll(now)? {
                Event::Arrived { id, .. } if self.has_stopped.get() => {
                    self.inner.respond(id, Response::empty(Self::LATE));
                }
                event => return Some(event),
            }
        }
    }

    fn wait(&self, until: Option<i64>, clock: &dyn Clock) -> bool {
        let time = (!self.has_stopped.get()).then_some(self.time);
        self.inner.wait(until.into_iter().chain(time).min(), clock)
    }
}

/// A server that has to stop finishes what it has got, and counts right.
#[test]
fn a_server_can_stop_at_every_turn() {
    let source = WORLD.to_string()
        + r#"
        fn serve() -> String {
            var settings = http.Settings.new(8080)
            settings.max_requests = 2
            var counts = ""
            for _ in 0..2 {
                match http.serve_with(settings, Back { name: "back" }) {
                    Ok(count) => { counts += "${count} " }
                    Err(why) => return why
                }
            }
            return counts
        }
        fn several(count: Int) -> List<String> {
            var got: List<String> = []
            for i in 0..count { got.push(ask("8080/", "a")) }
            return got
        }
        fn main() {
            scope {
                let server = spawn serve()
                scope {
                    let clients = [spawn several(3), spawn several(1), spawn several(2), spawn several(1)]
                    for got in clients.wait_all() { for line in got { print(line) } }
                }
                print(server.wait())
            }
        }"#;
    let module = compile(&source);
    let limits = Limits {
        max_tasks: 40,
        max_memory: 200_000,
        ..Limits::default()
    };
    let stopped = for_many(150, |mut random| {
        let seed = random.next();
        let (mut time, mut stopped) = (0, 0);
        loop {
            let network = StoppingNetwork {
                inner: SimulatedNetwork::default(),
                time,
                servers: RefCell::default(),
                has_stopped: Cell::new(false),
            };
            let clock = CountingClock {
                looks: Cell::new(0),
                limit: 0,
            };
            let ended = run_with(&module, &limits, Some(seed), &clock, &network);
            assert!(ended.trap.is_none(), "{seed} {time} {:?}", ended.trap);
            let mut lines: Vec<&str> = ended.out.lines().collect();
            let counts = lines.pop().unwrap();
            assert_eq!(lines.len(), 7, "{seed} {time} {lines:?}");
            let done = lines.iter().filter(|line| **line == "200 23a").count();
            let late = ["599 ", "nothing answers at localhost, port 8080"];
            let late = lines.iter().filter(|line| late.contains(line)).count();
            assert_eq!(done + late, 7, "{seed} {time} {lines:?}");
            assert_eq!(counts, format!("{done} 0 "), "{seed} {time}");
            if late == 0 {
                return stopped;
            }
            stopped += late;
            time += 1 + random.below(25) as i64;
        }
    });
    assert!(stopped > 10_000, "only {stopped} requests came too late");
}

/// The compiler only makes programs that use the numbers for servers and requests as
/// they should. This is bytecode that uses any number, in any order.
#[test]
fn wrong_numbers_do_no_harm() {
    const FUNCS: usize = 4;
    let texts = [
        "GET",
        "HEAD",
        "a b",
        "http://localhost:1/a",
        "http://localhost:2/",
        "localhost",
        "",
    ];
    let pairs = Ty::Collection(CollectionIdx(0));
    let task = Ty::Collection(CollectionIdx(1));
    // Six words, the texts, one more for results, headers and a task.
    let words: Vec<Reg> = (0..6).map(Reg::word).collect();
    let strings: Vec<Reg> = (0..texts.len() as u16).map(Reg::object).collect();
    let spare = Reg::object(texts.len() as u16);
    let headers = Reg::object(texts.len() as u16 + 1);
    let handle = Reg::object(texts.len() as u16 + 2);
    let consts = texts.map(|text| cns_bytecode::Const::Str(text.to_string()));
    let ended = for_many(6_000, |mut random| {
        let mut funcs = Vec::new();
        for index in 0..FUNCS {
            let mut args = Vec::new();
            let mut code: Vec<Instr> = Vec::new();
            for (i, &dst) in words.iter().enumerate() {
                let value = i as i32;
                code.push(Instr::LoadInt { dst, value });
            }
            for (i, &dst) in strings.iter().chain([&spare]).enumerate() {
                let value = cns_bytecode::ConstIdx((i % texts.len()) as u32);
                code.push(Instr::LoadStr { dst, value });
            }
            code.push(Instr::New { dst: headers });
            code.push(Instr::OpenScope {});
            for _ in 0..3 + random.below(12) {
                if index + 1 < FUNCS && random.percent(25) {
                    let func = index + 1 + random.below(FUNCS - index - 1);
                    code.push(Instr::Spawn {
                        dst: handle,
                        func: FuncIdx(func as u16),
                        args: ArgsIdx(0),
                    });
                    if random.percent(20) {
                        code.push(Instr::Cancel { task: handle });
                    }
                    continue;
                }
                let func = random.pick(&[
                    Native::Listen,
                    Native::NextRequest,
                    Native::TakeRequest,
                    Native::GiveResponse,
                    Native::Exchange,
                    Native::Exchange,
                ]);
                let mut list = |kinds: &[cns_bytecode::Kind], random: &mut Random| {
                    let start = ArgsIdx(args.len() as u16);
                    for kind in kinds {
                        args.push(match kind {
                            cns_bytecode::Kind::Int => random.pick(&words),
                            cns_bytecode::Kind::Str => random.pick(&strings),
                            cns_bytecode::Kind::Pairs => headers,
                            _ => unreachable!("not in these functions"),
                        });
                    }
                    start
                };
                let given = list(func.params(), &mut random);
                // Two results cannot go to the same place.
                let results = ArgsIdx(args.len() as u16);
                let (mut word, mut text) = (1, texts.len());
                for kind in func.results() {
                    args.push(match kind {
                        cns_bytecode::Kind::Int => {
                            word += 1;
                            words[word]
                        }
                        cns_bytecode::Kind::Pairs => headers,
                        _ => {
                            text -= 1;
                            strings[text]
                        }
                    });
                }
                code.push(Instr::Native {
                    func,
                    args: given,
                    results,
                });
            }
            code.push(match random.percent(50) {
                true => Instr::JoinScope {},
                false => Instr::CancelScope {},
            });
            let values = ArgsIdx(0);
            code.push(Instr::Return { values });
            let objects = [vec![Ty::Str; texts.len() + 1], vec![pairs, task]].concat();
            funcs.push(Function {
                name: format!("f{index}"),
                source: 0,
                params: Files::default(),
                results: Files::default(),
                regs: Files::sort([vec![Ty::Int; words.len()], objects].concat()),
                args,
                code,
                debug: Vec::new(),
            });
        }
        let module = Module {
            sources: vec!["test".to_string()],
            collections: vec![
                Collection::List(Files::sort([Ty::Str, Ty::Str])),
                Collection::Task(Files::default()),
            ],
            consts: consts.to_vec(),
            funcs,
            entry: FuncIdx(0),
        };
        let module = cns_bytecode::verify(module).unwrap();
        let mut ended = 0;
        for seed in [None, Some(random.next()), Some(random.next())] {
            let limits = Limits {
                budget: Some(10_000),
                max_tasks: 20,
                ..Limits::default()
            };
            let found = run(&module, &limits, seed, &SimulatedClock::new(0));
            ended += usize::from(found.trap.is_none());
        }
        ended
    });
    assert!(ended > 2_000, "only {ended} came to their end");
}

const AVERAGE: &str = r#"import std/http

struct Shop: http.Service {
    sales: List<Int>

    fn answer(self, request: http.Request) -> http.Response {
        return http.text(200, "${self.average()}")
    }

    fn average(self) -> Int { return 0 / self.sales.len() }
}

fn start(shop: Shop) {
    match http.serve(8080, shop) {
        Ok(_) => { }
        Err(why) => print("cannot start: ${why}")
    }
}

fn main() {
    scope {
        spawn start(Shop { sales: [] })
        match http.get("http://localhost:8080/average?password=1234") {
            Ok(response) => print(response.status)
            Err(error) => print("cannot ask: ${error}")
        }
    }
}
"#;

/// The standard library is not shown, as nobody wrote it for this program.
#[test]
fn an_error_is_shown_with_the_request() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("http");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.cns"), AVERAGE).unwrap();
    let asks = "http.get(\"http://localhost:8080/average?password=1234\")";
    let nobody = AVERAGE.replace(asks, "http.get(\"http://localhost:8081\")");
    std::fs::write(dir.join("nobody.cns"), nobody).unwrap();
    let cns = |args: &[&str]| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cns"));
        let output = command.args(args).current_dir(&dir).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let (out, err) = (text(output.stdout), text(output.stderr));
        (output.status.code().unwrap(), out, err)
    };

    let time = "2026-12-24T09:30:00Z";
    let error = "[R0002] Stopped: division by zero\n  \
                 in Shop.average (a.cns:10:38)\n  \
                 in Shop.answer (a.cns:7:34)\n  \
                 in a task from start (a.cns:14:11)\n  \
                 in a task from main (a.cns:22:9)\n\
                 While answering GET /average\n";
    let found = cns(&["run", "--now", time, "a.cns"]);
    assert_eq!(found, (3, String::new(), error.to_string()));
    let error = error.to_string() + "This was seed 1. To repeat it, use --seed 1\n";
    assert_eq!(
        cns(&["run", "--seeds", "3", "a.cns"]),
        (3, String::new(), error)
    );

    let error = "[R0017] Stopped: every task is waiting, and nothing can wake one\n  \
                 in main (nobody.cns:21:5)\n\
                 Also waiting:\n  \
                 in start (nobody.cns:14:11)\n  \
                 in a task from main (nobody.cns:22:9)\n\
                 In a simulated run, only the program itself can send it requests\n";
    let out = "cannot ask: nothing answers at localhost, port 8081\n";
    let found = cns(&["run", "--now", time, "nobody.cns"]);
    assert_eq!(found, (3, out.to_string(), error.to_string()));
}
