//! Tasks take turns in many orders, and that must not change what they give, nor
//! lose anything on its way from one to another.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::process::Command;
use std::time::{Duration, Instant};

use cns_bytecode::{
    ArgsIdx, Collection, CollectionIdx, Files, FuncIdx, Function, Instr, Module, Reg, Ty,
    VerifiedModule,
};
use cns_vm::{Clock, Host, Limits, NoDisk, SimulatedClock, SimulatedNetwork, Trap, TrapKind};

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
}

fn compile(source: &str) -> VerifiedModule {
    let (tree, diags) = cns_syntax::parse(source);
    assert!(diags.is_empty(), "{diags:?}\n{source}");
    let checked = cns_sema::check(&tree);
    let program = checked.unwrap_or_else(|diags| panic!("{diags:?}\n{source}"));
    let module = cns_ir::compile(&program, &tree.sources);
    let module = module.unwrap_or_else(|diags| panic!("{diags:?}\n{source}"));
    cns_bytecode::verify(module).unwrap()
}

/// Debug builds of the VM check at the end of a program that all memory was freed
/// and no task is left, so each run here is a test of that as well.
fn run(module: &VerifiedModule, limits: &Limits, seed: Option<u64>) -> (String, Option<Trap>) {
    run_at(module, limits, seed, &SimulatedClock::new(0))
}

fn run_at(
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
struct Writer {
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
    fn program(random: Random, timed: bool) -> String {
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

fn with_tasks(source: &str) -> String {
    let source = source.replace("SCOPE_LIMIT", "scope limit ");
    let source = source.replace("SCOPE", "scope").replace("SPAWN", "spawn");
    let source = source.replace("WAIT_ALL", ".wait_all()");
    let source = source.replace("WAIT", ".wait()").replace("TASK", "Task");
    source.replace("ALL_OK", "all_ok")
        + "fn all_ok(tasks: take List<Task<Result<Int, String>>>) -> Result<List<Int>, String> {
               return tasks.wait_all_ok()
           }"
}

fn without_tasks(source: &str) -> String {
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

#[test]
fn every_order_gives_the_same_results() {
    let spawned = for_many(600, |random| {
        let source = Writer::program(random, false);
        let limits = Limits {
            budget: Some(20_000),
            ..Limits::default()
        };
        let (wanted, trap) = run(&compile(&without_tasks(&source)), &limits, None);
        if trap.is_some() {
            // Calls of calls in loops can add up to very many.
            return 0;
        }
        let source = with_tasks(&source);
        let module = compile(&source);
        for seed in [None].into_iter().chain((0..15).map(Some)) {
            let (found, trap) = run(&module, &Limits::default(), seed);
            assert!(trap.is_none(), "{seed:?} {trap:?}\n{source}");
            assert_eq!(found, wanted, "{seed:?}\n{source}");
        }
        source.matches("spawn").count()
    });
    // Guards against the test quietly checking nothing.
    assert!(spawned > 3_000, "only {spawned} calls were in tasks");
}

/// Which tasks are done in time depends on how long they sleep, but not on the
/// order in which they take turns.
#[test]
fn every_order_takes_the_same_time() {
    let waits = for_many(600, |random| {
        let source = with_tasks(&Writer::program(random, true));
        let module = compile(&source);
        let limits = Limits {
            budget: Some(20_000),
            ..Limits::default()
        };
        let (wanted, trap) = run(&module, &limits, None);
        if trap.is_some() {
            return 0;
        }
        for seed in 0..15 {
            let (found, trap) = run(&module, &Limits::default(), Some(seed));
            assert!(trap.is_none(), "{seed:?} {trap:?}\n{source}");
            assert_eq!(found, wanted, "{seed:?}\n{source}");
        }
        source.matches("wait_at_most").count()
    });
    assert!(waits > 1_000, "only {waits} tasks had a time limit");
}

/// Each look at this clock moves it. The VM looks before each turn if somebody
/// waits for a certain time, so a limit of `n` ends at the n-th turn.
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

#[test]
fn a_task_can_be_stopped_at_every_turn() {
    // Does a bit of everything: lists and maps that are half changed, tasks that
    // wait for others, sleep, have a limit of their own, or have nobody left who
    // wants their result.
    let module = compile(
        "enum Problem { Odd(String), Late }
         fn words(n: Int) -> List<String> {
             var all: List<String> = []
             for i in 0..n { all.push(\"word ${i}\") }
             return all
         }
         fn count(n: Int) -> Result<Int, Problem> {
             var seen: Map<String, List<String>> = [:]
             for i in 0..n {
                 seen[\"${i % 7}\"] = words(i % 5)
                 seen[\"${i % 7}\"].push(\"last\")
             }
             if n % 2 == 1 { return Err(Problem.Odd(\"${n}\")) }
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
                 for i in 0..3 { naps.push(spawn napping([\"a\", \"b ${i}\"])) }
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
                         Ok(_) => print(\"done\")
                         Err(_) => print(\"late\")
                     }
                     None => print(\"stopped\")
                 }
                 let _ = odd.wait_at_most(Duration.microseconds(5))
             }
             print(\"end\")
         }",
    );
    let limits = Limits {
        max_tasks: 60,
        max_memory: 200_000,
        ..Limits::default()
    };
    let stopped = for_many(200, |mut random| {
        let seed = random.next();
        let mut stopped = 0;
        for limit in 0.. {
            let clock = CountingClock {
                looks: Cell::new(0),
                limit,
            };
            let (out, trap) = run_at(&module, &limits, Some(seed), &clock);
            assert!(trap.is_none(), "{seed} {limit} {trap:?}");
            match out.as_str() {
                "stopped\nend\n" => stopped += 1,
                "done\nend\n" | "late\nend\n" => return stopped,
                _ => panic!("{seed} {limit} {out}"),
            }
        }
        unreachable!("it is done at some point");
    });
    assert!(stopped > 5_000, "only stopped {stopped} times");
}

/// A random network of tasks that hand values on. Everything that is sent gets to one
/// of the last channels, where some task prints it.
struct Network {
    source: String,
    /// How many values each sender makes.
    sent: Vec<usize>,
    /// True if each value goes through one channel only.
    direct: bool,
}

impl Network {
    fn new(mut random: Random) -> Network {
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
    fn check(&self, out: &str) {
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

#[test]
fn channels_lose_and_repeat_nothing() {
    let sent = for_many(800, |random| {
        let network = Network::new(random);
        let module = compile(&network.source);
        for seed in [None].into_iter().chain((0..15).map(Some)) {
            let (out, trap) = run(&module, &Limits::default(), seed);
            assert!(trap.is_none(), "{seed:?} {trap:?}\n{}", network.source);
            network.check(&out);
        }
        network.sent.iter().sum()
    });
    assert!(sent > 8_000, "only {sent} values were sent");
}

/// Stops one of several tasks that use the same channels, at each of its turns. What
/// it had at that moment is gone, but nothing else, and the others go on.
#[test]
fn a_stopped_task_does_not_hold_up_a_channel() {
    let source = "
        fn source(id: Int, count: Int, out: Channel<List<Int>>) {
            for n in 0..count { out.send([id, n]) }
        }
        fn relay(from: Channel<List<Int>>, to: Channel<List<Int>>) {
            for pair in from { to.send(pair) }
        }
        fn sink(name: String, from: Channel<List<Int>>) {
            for pair in from { print(\"${name} ${pair[0]} ${pair[1]}\") }
        }
        fn main() {
            let limit = Time.now() - Time.from_unix(0)
            scope {
                let first: Channel<List<Int>> = Channel.new(SIZE)
                let second: Channel<List<Int>> = Channel.new(SIZE)
                let sinkA = spawn sink(\"a\", second)
                let sinkB = spawn sink(\"b\", second)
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
            print(\"end\")
        }";
    let limits = Limits {
        max_tasks: 6,
        max_memory: 20_000,
        ..Limits::default()
    };
    let stopped = for_many(120, |mut random| {
        let victim = ["source", "relay", "sink"][random.below(3)];
        let source = source.replace("SIZE", ["1", "2", "50"][random.below(3)]);
        // The one that is stopped is not there to wait for later.
        let (before, after) = source.split_once("print(VICTIM").unwrap();
        let after = after.replace(&format!("{victim}A.wait()\n"), "\n");
        let module = compile(&format!("{before}print({victim}A{after}"));
        let seed = random.next();
        // The others wait for the channels to be closed, so only a source is ever done.
        let turns = if victim == "source" { usize::MAX } else { 150 };
        let mut stopped = 0;
        for limit in 0..turns {
            let clock = CountingClock {
                looks: Cell::new(0),
                limit: limit as i64,
            };
            let (out, trap) = run_at(&module, &limits, Some(seed), &clock);
            assert!(trap.is_none(), "{victim} {seed} {limit} {trap:?}\n{out}");
            let lines = || out.lines();
            assert!(out.ends_with("end\n"), "{victim} {seed} {limit}\n{out}");
            let done = lines().any(|line| line == "true");
            let pairs = lines().filter_map(|line| {
                let mut words = line.split(' ').skip(1);
                let (id, n) = (words.next()?, words.next()?);
                Some((id.parse().unwrap(), n.parse().unwrap()))
            });
            let mut pairs: Vec<(usize, usize)> = pairs.collect();
            pairs.sort_unstable();
            let count = pairs.len();
            pairs.dedup();
            assert_eq!(pairs.len(), count, "{victim} {seed} {limit}\n{out}");
            if victim == "source" {
                // All that it has sent before.
                let own = pairs.iter().take_while(|pair| pair.0 == 0).count();
                let first = (0..own).map(|n| (0, n));
                let all: Vec<_> = first.chain((0..9).map(|n| (1, n))).collect();
                assert_eq!(pairs, all, "{seed} {limit}\n{out}");
                assert!(own == 9 || !done);
            } else {
                assert!(!done && count >= 17, "{victim} {seed} {limit}\n{out}");
            }
            if done {
                break;
            }
            stopped += 1;
        }
        stopped
    });
    assert!(stopped > 8_000, "only stopped {stopped} times");
}

/// The command uses the clock of this computer, unless it is told otherwise.
#[test]
fn real_time_passes() {
    let source = "fn nap(n: Int) -> Int { sleep(Duration.milliseconds(n))\n return n }
         fn forever() { while true { } }
         fn main() {
             let start = Time.now()
             scope {
                 let a = spawn nap(60)
                 let b = spawn nap(50)
                 print(a.wait() + b.wait())
                 let late = spawn forever()
                 print(late.wait_at_most(Duration.milliseconds(20)))
             }
             print(Time.now() - start < Duration.milliseconds(80))
         }";
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("real_time.cns");
    std::fs::write(&file, source).unwrap();
    let start = Instant::now();
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    let output = command.arg("run").arg(&file).output().unwrap();
    assert!(start.elapsed() >= Duration::from_millis(80));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "110\nfalse\nfalse\n"
    );

    // An hour that is over at once.
    let hour = source.replace("milliseconds", "minutes");
    std::fs::write(&file, hour.replace("while true { }", "nap(30)")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    let output = command
        .args(["run", "--seed", "1"])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "110\nfalse\nfalse\n"
    );
    assert!(start.elapsed() < Duration::from_secs(60));
}

#[test]
fn a_seed_always_gives_the_same_run() {
    let module = compile(
        "fn count(name: String) {
             for i in 0..20 {
                 var n = 0
                 while n < 30 { n += 1 }
                 print(\"${name} ${i}\")
             }
         }
         fn main() { scope { for name in [\"a\", \"b\", \"c\"] { spawn count(name) } } }",
    );
    let limits = Limits::default();
    let mut orders = HashSet::new();
    for seed in 0..50 {
        let (first, trap) = run(&module, &limits, Some(seed));
        assert!(trap.is_none());
        assert_eq!(run(&module, &limits, Some(seed)).0, first);
        // In any order, each task does its own things one after another.
        for name in ["a", "b", "c"] {
            let own = first.lines().filter(|line| line.starts_with(name));
            let wanted = (0..20).map(|i| format!("{name} {i}"));
            assert!(own.map(str::to_string).eq(wanted), "{first}");
        }
        orders.insert(first);
    }
    assert!(orders.len() > 30, "only {} orders", orders.len());
}

/// Each round would be over one of the limits if the one before left anything.
#[test]
fn cancelled_tasks_leave_nothing_behind() {
    let module = compile(
        "fn deep(n: Int, held: take List<String>) -> Int {
             if n == 0 { while true { } }
             return deep(n - 1, held) + 1
         }
         fn outer(n: Int) -> Result<Int, String> {
             scope {
                 let a = spawn deep(5, [\"a\", \"${n} b\"])
                 let b = spawn deep(5, [\"${n}\", \"c\"])
                 let c = spawn quick(n)
                 let n = c.wait()?
                 return Ok(a.wait() + b.wait() + n)
             }
         }
         fn quick(n: Int) -> Result<Int, String> {
             if n % 2 == 0 { return Err(\"${n} is even\") }
             return Ok(n)
         }
         fn list(n: Int) -> List<String> { return [\"${n}\", \"list\"] }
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
                         match a.wait() { Ok(_) => print(\"ok\"), Err(_) => { done += 1 } }
                     }
                     continue
                 }
             }
             print(\"${done}\")
         }",
    );
    let limits = Limits {
        max_calls: 60,
        max_registers: 1_000,
        max_tasks: 12,
        max_memory: 20_000,
        ..Limits::default()
    };
    for seed in [None].into_iter().chain((0..20).map(Some)) {
        let (out, trap) = run(&module, &limits, seed);
        assert!(trap.is_none(), "{seed:?} {trap:?}");
        assert_eq!(out, "6000\n", "{seed:?}");
    }
}

/// The compiler only makes programs in which tasks wait for those they started.
/// That can never get stuck, so this takes bytecode that is written by hand.
#[test]
fn a_stuck_program_shows_where_each_task_waits() {
    let task = Ty::Collection(CollectionIdx(0));
    let (o0, o1) = (Reg::object(0), Reg::object(1));
    let function = |name: &str, regs: Vec<Ty>, args, code| Function {
        name: name.to_string(),
        source: 0,
        params: Files::default(),
        results: Files::default(),
        regs: Files::sort(regs),
        args,
        code,
        debug: Vec::new(),
    };
    let none = ArgsIdx(0);
    let wait = |task| Instr::Wait {
        task,
        results: none,
    };
    let ret = Instr::Return { values: none };
    // Waits for a task that never was.
    let inner = vec![Instr::New { dst: o0 }, wait(o0), ret];
    let main = vec![
        Instr::OpenScope {},
        Instr::Spawn {
            dst: o0,
            func: FuncIdx(1),
            args: none,
        },
        Instr::Spawn {
            dst: o1,
            func: FuncIdx(1),
            args: none,
        },
        wait(o1),
        Instr::JoinScope {},
        ret,
    ];
    let module = Module {
        sources: vec!["test".to_string()],
        collections: vec![Collection::Task(Files::default())],
        consts: Vec::new(),
        funcs: vec![
            function("main", vec![task, task], Vec::new(), main),
            function("inner", vec![task], Vec::new(), inner),
        ],
        entry: FuncIdx(0),
    };
    let module = cns_bytecode::verify(module).unwrap();
    for seed in [None, Some(1), Some(2)] {
        let (_, trap) = run(&module, &Limits::default(), seed);
        let trap = trap.unwrap();
        assert!(matches!(trap.kind, TrapKind::Stuck), "{trap:?}");
        assert_eq!(trap.kind.code(), "R0017");
        let names = |trace: &[cns_vm::Location]| -> Vec<(String, bool)> {
            let calls = trace.iter();
            calls.map(|at| (at.func.clone(), at.started_task)).collect()
        };
        let main = ("main".to_string(), false);
        let inner = ("inner".to_string(), false);
        let started = ("main".to_string(), true);
        assert_eq!(names(&trap.trace), [main]);
        let waiting: Vec<_> = trap.waiting.iter().map(|trace| names(trace)).collect();
        assert_eq!(
            waiting,
            [[inner.clone(), started.clone()], [inner, started]]
        );
    }
}

/// Counts how many tasks of a scope there are at each moment, by what they print
/// when they start and end.
#[test]
fn a_limit_holds_in_every_order() {
    let source = "
        fn work(id: Int, turns: Int) -> Int {
            print(\"+\")
            for i in 0..turns { if i % 3 == id % 3 { sleep(Duration.milliseconds(id)) } }
            print(\"-\")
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
        fn stopped_early() { while true { } }";
    let full = for_many(60, |mut random| {
        let (limit, count) = (1 + random.below(6), 1 + random.below(20));
        let source = source.replace("LIMIT", &limit.to_string());
        let module = compile(&source.replace("COUNT", &count.to_string()));
        // It is not only the scope that holds them back.
        let limits = Limits {
            max_tasks: limit,
            ..Limits::default()
        };
        let mut full = 0;
        for seed in [None].into_iter().chain((0..15).map(Some)) {
            let (out, trap) = run(&module, &limits, seed);
            assert!(trap.is_none(), "{limit} {count} {seed:?} {trap:?}");
            let (mut now, mut most) = (0, 0);
            for line in out.lines() {
                now = if line == "+" { now + 1 } else { now - 1 };
                most = most.max(now);
            }
            assert_eq!(out.lines().count(), 2 * count);
            assert!(now == 0 && most <= limit, "{limit} {count} {seed:?}\n{out}");
            full += usize::from(most == limit);
        }
        full
    });
    assert!(full > 500, "only full {full} times");
}

/// As many as are allowed without asking for more.
#[test]
fn very_many_tasks_at_once() {
    let source = "
        struct User { id: Int, name: String }
        fn load(id: Int) -> User {
            sleep(Duration.seconds(1))
            return User { id: id, name: \"user ${id}\" }
        }
        fn main() {
            scope {
                var users: List<Task<User>> = []
                for id in 0..COUNT { users.push(spawn load(id)) }
                let all = users.wait_all()
                assert(all.len() == COUNT && all[COUNT - 1].name == \"user ${COUNT - 1}\")
                print(\"done\")
            }
        }";
    let limits = Limits::default();
    let module = |count: usize| compile(&source.replace("COUNT", &count.to_string()));
    let (out, trap) = run(&module(limits.max_tasks), &limits, None);
    assert!(trap.is_none(), "{trap:?}");
    assert_eq!(out, "done\n");
    let (_, trap) = run(&module(limits.max_tasks + 1), &limits, None);
    assert_eq!(trap.unwrap().kind.code(), "R0019");
}

/// The stock is in a channel, so that only one task has it at a time. One version puts
/// it back while it calculates, which is no problem in the normal order.
#[test]
fn seeds_find_a_planted_mistake() {
    let program = |hold: &str| {
        "fn get(stock: Channel<Int>) -> Int {
             return match stock.receive() { Some(count) => count, None => 0 }
         }
         fn buy(stock: Channel<Int>) {
             let count = get(stock)
             HOLD
             stock.send(count - 1)
         }
         fn main() {
             let stock: Channel<Int> = Channel.new(1)
             stock.send(10)
             scope { for _ in 0..2 { spawn buy(stock) } }
             let left = get(stock)
             print(\"${left} left\")
             assert(left == 8)
         }"
        .replace("HOLD", hold)
    };
    let bad = program("stock.send(count)\nget(stock)");
    let good = program("");
    let file = |name: &str, source: &str| {
        let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::write(&file, source).unwrap();
        file
    };
    let (bad, good) = (file("seeds_bad.cns", &bad), file("seeds_good.cns", &good));
    let cns = |options: &[&str], file: &std::path::Path| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
        let output = command.arg("run").args(options).arg(file).output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let code = output.status.code().unwrap();
        (code, text(output.stdout), text(output.stderr))
    };

    let (code, out, err) = cns(&["--seeds", "300"], &good);
    let all_good = "no seed from 1 to 300 stops the program\n";
    assert_eq!((code, out.as_str(), err.as_str()), (0, all_good, ""));

    assert_eq!(cns(&[], &bad), (0, "8 left\n".to_string(), String::new()));
    let (code, out, err) = cns(&["--seeds", "300"], &bad);
    assert_eq!((code, out.as_str()), (3, "9 left\n"), "{err}");
    assert!(
        err.contains("[R0021] Stopped: `left == 8` is false"),
        "{err}"
    );
    let (report, hint) = err.trim_end().rsplit_once('\n').unwrap();
    let (_, seed) = hint.rsplit_once(' ').unwrap();
    let again = cns(&["--seed", seed], &bad);
    assert_eq!(again, (3, out, format!("{report}\n")));
    // It is the first one, and the last to be tried.
    assert_eq!(cns(&["--seeds", seed], &bad).2, err);
    let before = (seed.parse::<u64>().unwrap() - 1).to_string();
    if before != "0" {
        assert_eq!(cns(&["--seeds", &before], &bad).0, 0);
    }

    // The clock can be set as well.
    let year = "fn main() { assert(Time.now().date().year() == 2030) }";
    let year = file("seeds_year.cns", year);
    let in_2030 = ["--now", "2030-06-01T00:00:00Z", "--seeds", "3"];
    let all_good = "no seed from 1 to 3 stops the program\n".to_string();
    assert_eq!(cns(&in_2030, &year), (0, all_good, String::new()));
    assert_eq!(cns(&["--seeds", "3"], &year).0, 3);

    // Nothing to try, or too much said.
    assert_eq!(cns(&["--seeds", "0"], &good).0, 2);
    assert_eq!(cns(&["--seeds", "5", "--seed", "1"], &good).0, 2);
}

/// Seeds are there to find programs that depend on the order. Tasks can only notice
/// each other at a channel, so all orders have to be possible there.
#[test]
fn seeds_try_every_order_at_a_channel() {
    let module = compile(
        "fn put(name: String, to: Channel<String>) {
            to.send(name)
            to.send(name)
        }
        fn main() {
            let all: Channel<String> = Channel.new(4)
            scope {
                spawn put(\"a\", all)
                spawn put(\"b\", all)
            }
            all.close()
            for name in all { print(name) }
        }",
    );
    // Each of them often enough to be found without trying very many seeds.
    let orders = (0..300).map(|seed| {
        let (out, trap) = run(&module, &Limits::default(), Some(seed));
        assert!(trap.is_none(), "{seed} {trap:?}");
        out.replace('\n', "")
    });
    let mut orders: Vec<String> = orders.collect::<HashSet<_>>().into_iter().collect();
    orders.sort_unstable();
    let all = ["aabb", "abab", "abba", "baab", "baba", "bbaa"];
    assert_eq!(orders, all);

    // One task can also be far behind the others.
    let module = compile(
        "fn many(to: Channel<Int>) { for i in 0..20 { to.send(i) } }
        fn one(to: Channel<Int>) { to.send(-1) }
        fn main() {
            let all: Channel<Int> = Channel.new(100)
            scope {
                spawn one(all)
                spawn many(all)
                spawn many(all)
            }
            all.close()
            var last = 0
            for n in all { last = n }
            print(last)
        }",
    );
    let runs = (0..300).map(|seed| run(&module, &Limits::default(), Some(seed)).0);
    let late = runs.filter(|out| out == "-1\n").count();
    assert!(late > 5, "only {late} times");
}

/// What `assert` says is what the program says.
#[test]
fn a_false_assert_shows_its_condition() {
    for (condition, shown) in [
        ("n > 3", "n > 3"),
        ("  (n == 1) || n==2  ", "(n == 1) || n==2"),
        ("[\"ü ü\"].len() == n", "[\"ü ü\"].len() == n"),
        ("n > 3 &&  // comment\n n < 5", "n > 3 &&  // comment ..."),
        ("n\n == 5", "n ..."),
    ] {
        let source = format!("fn main() {{ let n = 3\n assert({condition}) }}");
        let (_, trap) = run(&compile(&source), &Limits::default(), None);
        let trap = trap.unwrap();
        assert_eq!(trap.kind.to_string(), format!("`{shown}` is false"));
        let pos = trap.trace[0].pos.unwrap();
        assert_eq!((pos.line, pos.col), (2, 2));
    }
}
