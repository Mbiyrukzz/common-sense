//! Programs with tasks: random ones, and some that do a bit of everything.

use std::collections::HashMap;
use std::fmt::Write;

use cns_bytecode::VerifiedModule;
use cns_vm::{Clock, Host, Limits, NoDisk, SimulatedNetwork, Trap};

use crate::common::Random;

pub fn compile(source: &str) -> VerifiedModule {
    let (tree, diags) = cns_syntax::parse(source);
    assert!(diags.is_empty(), "{diags:?}\n{source}");
    let checked = cns_sema::check(&tree);
    let program = checked.unwrap_or_else(|diags| panic!("{diags:?}\n{source}"));
    let module = cns_ir::compile(&program, &tree.sources);
    let module = module.unwrap_or_else(|diags| panic!("{diags:?}\n{source}"));
    cns_bytecode::verify(module).unwrap()
}

pub fn run_at(
    module: &VerifiedModule,
    limits: &Limits,
    seed: Option<u64>,
    clock: &dyn Clock,
) -> (String, Option<Trap>) {
    let mut out = Vec::new();
    let host = Host {
        out: &mut out,
        clock,
        disk: &NoDisk,
        env: &|_| None,
        args: &[],
        input: &cns_vm::NoInput,
        databases: std::rc::Rc::new(cns_vm::NoDatabases),
        network: &SimulatedNetwork::default(),
        failed: None,
        seed,
    };
    let trap = cns_vm::run(module, limits, host).err();
    (String::from_utf8(out).unwrap(), trap)
}

/// What a function of a random program takes and gives.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Number,
    /// Gives a Result.
    Risky,
    /// Takes a List as its own, and gives one.
    Change,
    /// Only reads a List.
    Sum,
    Text,
}

impl Kind {
    fn signature(self) -> &'static str {
        match self {
            Kind::Number => "(n: Int) -> Int",
            Kind::Risky => "(n: Int) -> Result<Int, String>",
            Kind::Change => "(list: take List<Int>) -> List<Int>",
            Kind::Sum => "(list: List<Int>) -> Int",
            Kind::Text => "(text: String) -> String",
        }
    }
}

/// Writes random programs in which no task does anything that others can notice.
/// So they mean the same when all calls are normal ones.
pub struct Writer {
    random: Random,
    /// Whether tasks also sleep, are stopped, and have only so much time.
    timed: bool,
    out: String,
    kinds: Vec<Kind>,
    /// The function that is being written. It only calls later ones.
    func: usize,
    /// How many scopes and loops there are around the current statement.
    scopes: usize,
    loops: usize,
    names: usize,
}

impl Writer {
    pub fn program(random: Random, timed: bool) -> String {
        let mut writer = Writer {
            random,
            timed,
            out: String::new(),
            kinds: vec![Kind::Number],
            func: 0,
            scopes: 0,
            loops: 0,
            names: 0,
        };
        let all = [
            Kind::Number,
            Kind::Risky,
            Kind::Change,
            Kind::Sum,
            Kind::Text,
        ];
        for _ in 0..5 {
            let kind = all[writer.random.below(all.len())];
            writer.kinds.push(kind);
        }
        for func in 0..writer.kinds.len() {
            writer.function(func);
        }
        writer.out += "fn main() {
            let start = Time.now()
            for n in 0..6 { print(\"${f0(n)}\") }
            print(Time.now() - start)
        }\n";
        writer.out
    }

    fn function(&mut self, func: usize) {
        self.func = func;
        let kind = self.kinds[func];
        let signature = kind.signature();
        let start = match kind {
            Kind::Number | Kind::Risky => "var total = n",
            Kind::Change | Kind::Sum => "var total = 1\nfor x in list { total = mix(total, x) }",
            Kind::Text => "var total = text.len()",
        };
        writeln!(self.out, "fn f{func}{signature} {{\n{start}").unwrap();
        self.block(3);
        self.give();
        self.out += "}\n";
        if func == 0 {
            self.out += "fn mix(a: Int, b: Int) -> Int { return (a * 31 + b) % 1009 }\n";
        }
    }

    fn give(&mut self) {
        let give = match self.kinds[self.func] {
            Kind::Number | Kind::Sum => "return total",
            Kind::Risky if self.random.below(3) == 0 => "return Err(\"no ${total}\")",
            Kind::Risky => "return Ok(total)",
            Kind::Change => "return [total, 1, total]",
            Kind::Text => "return \"text ${total}\"",
        };
        writeln!(self.out, "{give}").unwrap();
    }

    fn name(&mut self) -> String {
        self.names += 1;
        format!("v{}", self.names)
    }

    /// Statements in a block of their own. `depth` limits what is inside.
    fn block(&mut self, depth: usize) {
        // The variables with a task that nobody has waited for yet.
        let mut tasks: Vec<(String, Kind)> = Vec::new();
        for _ in 0..2 + self.random.below(5) {
            match self.random.below(if self.timed { 16 } else { 12 }) {
                0 => {
                    let n = self.random.below(100);
                    writeln!(self.out, "total = mix(total, {n})").unwrap();
                }
                1 if depth > 0 => {
                    let (name, count) = (self.name(), 1 + self.random.below(3));
                    writeln!(self.out, "for {name} in 0..{count} {{").unwrap();
                    self.loops += 1;
                    writeln!(self.out, "total = mix(total, {name})").unwrap();
                    self.block(depth - 1);
                    self.loops -= 1;
                    self.out += "}\n";
                }
                2..=4 if depth > 0 => {
                    let limit = [0, 0, 1, 2, 5][self.random.below(5)];
                    match limit {
                        0 => self.out += "SCOPE {\n",
                        _ => writeln!(self.out, "SCOPE_LIMIT({limit}) {{").unwrap(),
                    }
                    self.scopes += 1;
                    self.block(depth - 1);
                    self.scopes -= 1;
                    self.out += "}\n";
                }
                5 => {
                    let n = 3 + self.random.below(4);
                    writeln!(self.out, "if total % {n} == 0 {{").unwrap();
                    match self.random.below(3) {
                        0 if self.loops > 0 => self.out += "break\n",
                        1 if self.loops > 0 => self.out += "continue\n",
                        _ => self.give(),
                    }
                    self.out += "}\n";
                }
                6 | 7 if !tasks.is_empty() => {
                    let at = self.random.below(tasks.len());
                    let (name, kind) = tasks.swap_remove(at);
                    self.wait(&name, kind);
                }
                8 if self.scopes > 0 => self.many(),
                9 if self.scopes > 0 => self.many_risky(),
                12 | 13 => {
                    let duration = self.duration();
                    writeln!(self.out, "sleep({duration})").unwrap();
                }
                14 if !tasks.is_empty() => {
                    let at = self.random.below(tasks.len());
                    let (name, _) = tasks.swap_remove(at);
                    writeln!(self.out, "{name}.cancel()").unwrap();
                }
                _ if self.scopes > 0 => tasks.extend(self.start()),
                _ => {}
            }
        }
        for (name, kind) in tasks {
            // The others are left to the scope.
            if kind == Kind::Risky || self.random.below(2) == 0 {
                self.wait(&name, kind);
            }
        }
    }

    /// A later function, with an argument for it.
    fn call(&mut self) -> Option<(String, Kind)> {
        let later = self.kinds.len() - self.func - 1;
        if later == 0 {
            return None;
        }
        let func = self.func + 1 + self.random.below(later);
        let kind = self.kinds[func];
        let arg = match kind {
            Kind::Number | Kind::Risky => "total",
            Kind::Change | Kind::Sum => "[total, 2, 3]",
            Kind::Text => "\"${total}\"",
        };
        Some((format!("f{func}({arg})"), kind))
    }

    fn start(&mut self) -> Option<(String, Kind)> {
        let (call, kind) = self.call()?;
        let name = self.name();
        writeln!(self.out, "let {name} = SPAWN {call}").unwrap();
        Some((name, kind))
    }

    /// Of random length, so that no two things happen at the same time. If they
    /// did, their order would matter.
    fn duration(&mut self) -> String {
        let (a, b) = (self.random.below(1_000), self.random.below(1_000_000));
        format!("Duration.microseconds(total * {a} + {b})")
    }

    fn wait(&mut self, name: &str, kind: Kind) {
        if self.timed && self.random.below(2) == 0 {
            let use_it = match kind {
                Kind::Number | Kind::Sum => "{ total = mix(total, given) }",
                Kind::Risky => {
                    "match given { Ok(n) => { total = mix(total, n) }
                     Err(text) => { total = mix(total, text.len()) } }"
                }
                Kind::Change => "{ for x in given { total = mix(total, x) } }",
                Kind::Text => "{ total = mix(total, given.len()) }",
            };
            let duration = self.duration();
            writeln!(
                self.out,
                "match {name}.wait_at_most({duration}) {{
                     Some(given) => {use_it}
                     None => {{ total = mix(total, 5) }}
                 }}"
            )
            .unwrap();
            return;
        }
        let text = match kind {
            Kind::Number | Kind::Sum => format!("total = mix(total, {name}WAIT)"),
            Kind::Risky if self.kinds[self.func] == Kind::Risky => {
                format!("total = mix(total, {name}WAIT?)")
            }
            Kind::Risky => format!(
                "match {name}WAIT {{ Ok(n) => {{ total = mix(total, n) }}
                 Err(text) => {{ total = mix(total, text.len()) }} }}"
            ),
            Kind::Change => format!("for x in {name}WAIT {{ total = mix(total, x) }}"),
            Kind::Text => format!("total = mix(total, {name}WAIT.len())"),
        };
        writeln!(self.out, "{text}").unwrap();
    }

    /// A List of tasks that all do the same.
    fn many(&mut self) {
        let func = (self.func + 1..self.kinds.len()).find(|&i| self.kinds[i] == Kind::Number);
        let Some(func) = func else { return };
        let (name, count) = (self.name(), 1 + self.random.below(4));
        writeln!(
            self.out,
            "var {name}: List<TASK<Int>> = []
             for i in 0..{count} {{ {name}.push(SPAWN f{func}(total + i)) }}"
        )
        .unwrap();
        let get = match self.random.below(3) {
            0 => format!("for x in {name}WAIT_ALL {{ total = mix(total, x) }}"),
            one => {
                let last = ["0", "LAST.len() - 1"][one - 1].replace("LAST", &name);
                format!(
                    "while {name}.len() > 0 {{
                         total = mix(total, {name}.remove({last})WAIT)
                     }}"
                )
            }
        };
        writeln!(self.out, "{get}").unwrap();
    }

    /// A List of tasks that can fail. If one does, the others are stopped.
    fn many_risky(&mut self) {
        let func = (self.func + 1..self.kinds.len()).find(|&i| self.kinds[i] == Kind::Risky);
        let Some(func) = func else { return };
        let calls: Vec<String> = (0..1 + self.random.below(4))
            .map(|i| format!("SPAWN f{func}(total + {i})"))
            .collect();
        writeln!(
            self.out,
            "match ALL_OK([{}]) {{
                 Ok(all) => {{ for x in all {{ total = mix(total, x) }} }}
                 Err(text) => {{ total = mix(total, text.len()) }}
             }}",
            calls.join(", ")
        )
        .unwrap();
    }
}

pub fn with_tasks(source: &str) -> String {
    let source = source.replace("SCOPE_LIMIT", "scope limit ");
    let source = source.replace("SCOPE", "scope").replace("SPAWN", "spawn");
    let source = source.replace("WAIT_ALL", ".wait_all()");
    let source = source.replace("WAIT", ".wait()").replace("TASK", "Task");
    source.replace("ALL_OK", "all_ok")
        + "fn all_ok(tasks: take List<Task<Result<Int, String>>>) -> Result<List<Int>, String> {
               return tasks.wait_all_ok()
           }"
}

pub fn without_tasks(source: &str) -> String {
    let source = source.replace("SCOPE_LIMIT", "if 0 < ");
    let source = source.replace("SCOPE", "if true").replace("SPAWN ", "");
    let source = source.replace("WAIT_ALL", "").replace("WAIT", "");
    let source = source.replace("List<TASK<Int>>", "List<Int>");
    source.replace("ALL_OK", "all_ok")
        + "fn all_ok(results: take List<Result<Int, String>>) -> Result<List<Int>, String> {
               var all: List<Int> = []
               var left = results
               while left.len() > 0 { all.push(left.remove(0)?) }
               return Ok(all)
           }"
}

/// A random network of tasks that hand values on. Everything that is sent gets to one
/// of the last channels, where some task prints it.
pub struct Network {
    pub source: String,
    /// How many values each sender makes.
    pub sent: Vec<usize>,
    /// True if each value goes through one channel only.
    direct: bool,
}

impl Network {
    pub fn new(mut random: Random) -> Network {
        // Each layer has channels, and tasks that receive from them. All but those of
        // the last one send what they get to the next layer.
        let layers = 1 + random.below(3);
        let channels: Vec<usize> = (0..layers).map(|_| 1 + random.below(3)).collect();
        let mut main = String::new();
        for (layer, &count) in channels.iter().enumerate() {
            for i in 0..count {
                let size = [1, 1, 2, 3, 100][random.below(5)];
                let name = format!("c{layer}_{i}");
                writeln!(main, "let {name}: Channel<Item> = Channel.new({size})").unwrap();
            }
        }
        // Who sends to the channels of each layer. Once those are done, it is closed.
        let mut senders: Vec<Vec<String>> = vec![Vec::new(); layers + 1];
        let mut starts = Vec::new();
        let mut sent = Vec::new();
        for i in 0..1 + random.below(4) {
            let count = random.below(12);
            let (a, b) = (random.below(channels[0]), random.below(channels[0]));
            sent.push(count);
            senders[0].push(format!("s{i}"));
            starts.push(format!(
                "let s{i} = spawn source({i}, {count}, c0_{a}, c0_{b}, {})",
                random.below(4)
            ));
        }
        for (layer, &count) in channels.iter().enumerate() {
            for i in 0..count {
                for j in 0..1 + random.below(3) {
                    let name = format!("t{layer}_{i}_{j}");
                    let from = format!("c{layer}_{i}");
                    let start = if let Some(&next) = channels.get(layer + 1) {
                        let (a, b) = (random.below(next), random.below(next));
                        let next = layer + 1;
                        let relay = ["relay", "relay_all"][random.below(2)];
                        format!("{relay}({from}, c{next}_{a}, c{next}_{b})")
                    } else {
                        // At least one of them has to receive until the end.
                        let most = [1_000, random.below(5)][usize::from(j > 0)];
                        format!("sink(\"{name}\", {from}, {most})")
                    };
                    starts.push(format!("let {name} = spawn {start}"));
                    senders[layer + 1].push(name);
                }
            }
        }
        for i in (1..starts.len()).rev() {
            starts.swap(i, random.below(i + 1));
        }
        main += &starts.join("\n");
        for (layer, &count) in channels.iter().enumerate() {
            for sender in &senders[layer] {
                write!(main, "\n{sender}.wait()").unwrap();
            }
            for i in 0..count {
                write!(main, "\nc{layer}_{i}.close()").unwrap();
            }
        }
        let source = format!(
            "struct Item {{ from: Int, n: Int, half: Float, text: String, list: List<Int> }}
             fn item(from: Int, n: Int) -> Item {{
                 let half = to_float(n) / 2.0
                 return Item {{ from: from, n: n, half: half, text: \"${{from}} ${{n}}\", list: [n] }}
             }}
             fn source(id: Int, count: Int, a: Channel<Item>, b: Channel<Item>, pause: Int) {{
                 for n in 0..count {{
                     if n % 4 == pause {{ sleep(Duration.seconds(id)) }}
                     if n % 2 == 0 {{ a.send(item(id, n)) }} else {{ b.send(item(id, n)) }}
                 }}
             }}
             fn relay(from: Channel<Item>, a: Channel<Item>, b: Channel<Item>) {{
                 for item in from {{
                     if item.n % 3 == 0 {{ a.send(item) }} else {{ b.send(item) }}
                 }}
             }}
             // Receives everything before it sends any of it.
             fn relay_all(from: Channel<Item>, a: Channel<Item>, b: Channel<Item>) {{
                 var all: List<Item> = []
                 while true {{
                     match from.receive() {{
                         Some(item) => all.push(item)
                         None => break
                     }}
                 }}
                 while all.len() > 0 {{
                     a.send(all.remove(0))
                     if all.len() > 0 {{ b.send(all.remove(all.len() - 1)) }}
                 }}
             }}
             fn sink(name: String, from: Channel<Item>, most: Int) {{
                 var count = 0
                 while count < most {{
                     match from.receive() {{
                         Some(item) => {{
                             let good = item.list.len() == 1 && item.list[0] == item.n
                             let same = item.half * 2.0 == to_float(item.n)
                             print(\"${{name}} ${{item.text}} ${{good && same}}\")
                         }}
                         None => return
                     }}
                     count += 1
                 }}
             }}
             fn main() {{ scope {{\n{main}\n}} }}\n"
        );
        Network {
            source,
            sent,
            direct: layers == 1,
        }
    }

    /// Checks that everything arrived once, and in order where that can be told.
    pub fn check(&self, out: &str) {
        let mut found = Vec::new();
        // The last value from each sender, for each task that prints.
        let mut last: HashMap<(&str, usize), usize> = HashMap::new();
        for line in out.lines() {
            let words: Vec<&str> = line.split(' ').collect();
            let [name, from, n, "true"] = words[..] else {
                panic!("{line}\n{}", self.source);
            };
            let (from, n) = (from.parse().unwrap(), n.parse().unwrap());
            if let Some(before) = last.insert((name, from), n) {
                assert!(!self.direct || before < n, "{line}\n{}", self.source);
            }
            found.push((from, n));
        }
        found.sort_unstable();
        let sent = self.sent.iter().enumerate();
        let sent: Vec<_> = sent
            .flat_map(|(i, &n)| (0..n).map(move |n| (i, n)))
            .collect();
        assert_eq!(found, sent, "{}", self.source);
    }
}

/// Starts a task with a time limit, and prints whether that was over first. The clock shows the
/// limit when the program starts. The task has a bit of everything: lists and maps that are half
/// changed, and tasks that wait for others, sleep, have a limit of their own, or have nobody left
/// who wants their result.
pub const EVERY_TURN: &str = r#"
enum Problem { Odd(String), Late }
fn words(n: Int) -> List<String> {
    var all: List<String> = []
    for i in 0..n { all.push("word ${i}") }
    return all
}
fn count(n: Int) -> Result<Int, Problem> {
    var seen: Map<String, List<String>> = [:]
    for i in 0..n {
        seen["${i % 7}"] = words(i % 5)
        seen["${i % 7}"].push("last")
    }
    if n % 2 == 1 { return Err(Problem.Odd("${n}")) }
    return Ok(seen.len())
}
fn napping(name: take List<String>) -> Int {
    for i in 1..8 { sleep(Duration.microseconds(i * 3)) }
    return name.len()
}
fn tree(depth: Int) -> Int {
    if depth == 0 { return words(3).len() }
    scope {
        let left = spawn tree(depth - 1)
        let right = spawn tree(depth - 1)
        return left.wait() + right.wait()
    }
}
fn all(n: Int) -> Result<Int, Problem> {
    var total = 0
    scope {
        var naps: List<Task<Int>> = []
        for i in 0..3 { naps.push(spawn napping(["a", "b ${i}"])) }
        let tree = spawn tree(3)
        let unused = spawn words(20)
        let count = spawn count(n)
        match count.wait_at_most(Duration.microseconds(60)) {
            Some(result) => { total += result? }
            None => return Err(Problem.Late)
        }
        total += tree.wait()
        naps.remove(1).cancel()
        while naps.len() > 0 { total += naps.remove(0).wait() }
    }
    return Ok(total)
}
fn main() {
    let limit = Time.now() - Time.from_unix(0)
    scope {
        let task = spawn all(40)
        let odd = spawn all(41)
        match task.wait_at_most(limit) {
            Some(result) => match result {
                Ok(_) => print("done")
                Err(_) => print("late")
            }
            None => print("stopped")
        }
        let _ = odd.wait_at_most(Duration.microseconds(5))
    }
    print("end")
}
"#;

/// Several tasks use the same channels, and one of them has a time limit. That is what the clock
/// shows when the program starts.
pub fn stopped_at_a_channel(victim: &str, size: usize) -> String {
    let source = r#"
fn source(id: Int, count: Int, out: Channel<List<Int>>) {
    for n in 0..count { out.send([id, n]) }
}
fn relay(from: Channel<List<Int>>, to: Channel<List<Int>>) {
    for pair in from { to.send(pair) }
}
fn sink(name: String, from: Channel<List<Int>>) {
    for pair in from { print("${name} ${pair[0]} ${pair[1]}") }
}
fn main() {
    let limit = Time.now() - Time.from_unix(0)
    scope {
        let first: Channel<List<Int>> = Channel.new(SIZE)
        let second: Channel<List<Int>> = Channel.new(SIZE)
        let sinkA = spawn sink("a", second)
        let sinkB = spawn sink("b", second)
        let relayA = spawn relay(first, second)
        let relayB = spawn relay(first, second)
        let sourceA = spawn source(0, 9, first)
        let sourceB = spawn source(1, 9, first)
        print(VICTIM.wait_at_most(limit))
        sourceA.wait()
        sourceB.wait()
        first.close()
        relayA.wait()
        relayB.wait()
        second.close()
    }
    print("end")
}
"#;
    let source = source.replace("SIZE", &size.to_string());
    // The one that is stopped is not there to wait for later.
    let (before, after) = source.split_once("print(VICTIM").unwrap();
    let after = after.replace(&format!("{victim}A.wait()\n"), "\n");
    format!("{before}print({victim}A{after}")
}

/// Stops many tasks, one round after another.
pub const CANCELLED: &str = r#"
fn deep(n: Int, held: take List<String>) -> Int {
    if n == 0 { while true { } }
    return deep(n - 1, held) + 1
}
fn outer(n: Int) -> Result<Int, String> {
    scope {
        let a = spawn deep(5, ["a", "${n} b"])
        let b = spawn deep(5, ["${n}", "c"])
        let c = spawn quick(n)
        let n = c.wait()?
        return Ok(a.wait() + b.wait() + n)
    }
}
fn quick(n: Int) -> Result<Int, String> {
    if n % 2 == 0 { return Err("${n} is even") }
    return Ok(n)
}
fn list(n: Int) -> List<String> { return ["${n}", "list"] }
fn main() {
    var done = 0
    for i in 0..3000 {
        scope {
            let a = spawn outer(i)
            let b = spawn list(i)
            let _ = spawn outer(i + 1)
            if i % 5 == 0 { continue }
            done += b.wait().len()
            if i % 2 == 0 {
                match a.wait() { Ok(_) => print("ok"), Err(_) => { done += 1 } }
            }
            continue
        }
    }
    print("${done}")
}
"#;

/// So many tasks at once.
pub fn very_many(count: usize) -> String {
    let source = r#"
struct User { id: Int, name: String }
fn load(id: Int) -> User {
    sleep(Duration.seconds(1))
    return User { id: id, name: "user ${id}" }
}
fn main() {
    scope {
        var users: List<Task<User>> = []
        for id in 0..COUNT { users.push(spawn load(id)) }
        let all = users.wait_all()
        assert(all.len() == COUNT && all[COUNT - 1].name == "user ${COUNT - 1}")
        print("done")
    }
}
"#;
    source.replace("COUNT", &count.to_string())
}

/// A scope with a limit, whose tasks print when they start and end.
pub fn with_limit(limit: usize, count: usize) -> String {
    let source = r#"
fn work(id: Int, turns: Int) -> Int {
    print("+")
    for i in 0..turns { if i % 3 == id % 3 { sleep(Duration.milliseconds(id)) } }
    print("-")
    return id
}
fn main() {
    scope limit LIMIT {
        var tasks: List<Task<Int>> = []
        for id in 0..COUNT {
            tasks.push(spawn work(id, id * 7 % 5))
            if id % 4 == 3 {
                let stopped = spawn stopped_early()
                stopped.cancel()
            }
        }
        for id, given in tasks.wait_all() { assert(id == given) }
    }
}
fn stopped_early() { while true { } }
"#;
    let source = source.replace("LIMIT", &limit.to_string());
    source.replace("COUNT", &count.to_string())
}
