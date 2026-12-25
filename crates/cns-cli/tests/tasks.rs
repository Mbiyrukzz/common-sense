//! Tasks take turns in many orders, and that must not change what they give, nor
//! lose anything on its way from one to another.

#[allow(dead_code)]
mod common;
#[path = "common/tasks.rs"]
mod programs;

use std::collections::HashSet;
use std::process::Command;
use std::time::{Duration, Instant};

use cns_bytecode::{
    ArgsIdx, Collection, CollectionIdx, Files, FuncIdx, Function, Instr, Module, Reg, Ty,
    VerifiedModule,
};
use cns_vm::{Limits, SimulatedClock, Trap, TrapKind};

use common::Random;
use programs::{
    CANCELLED, EVERY_TURN, Network, Writer, compile, run_at, stopped_at_a_channel, very_many,
    with_limit, with_tasks, without_tasks,
};

/// Debug builds of the VM check at the end of a program that all memory was freed
/// and no task is left, so each run here is a test of that as well.
fn run(module: &VerifiedModule, limits: &Limits, seed: Option<u64>) -> (String, Option<Trap>) {
    run_at(module, limits, seed, &SimulatedClock::new(0))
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

/// The clock moves whenever somebody looks. The VM looks before each turn if a task waits for a certain
/// time, so a limit of `n` ends at the n-th turn.
#[test]
fn a_task_can_be_stopped_at_every_turn() {
    let module = compile(EVERY_TURN);
    let limits = Limits {
        max_tasks: 60,
        max_memory: 200_000,
        ..Limits::default()
    };
    let stopped = for_many(200, |mut random| {
        let seed = random.next();
        let mut stopped = 0;
        for limit in 0.. {
            let clock = SimulatedClock::new(limit).with_step(1);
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
    let limits = Limits {
        max_tasks: 6,
        max_memory: 20_000,
        ..Limits::default()
    };
    let stopped = for_many(120, |mut random| {
        let victim = ["source", "relay", "sink"][random.below(3)];
        let module = compile(&stopped_at_a_channel(victim, [1, 2, 50][random.below(3)]));
        let seed = random.next();
        // The others wait for the channels to be closed, so only a source is ever done.
        let turns = if victim == "source" { usize::MAX } else { 150 };
        let mut stopped = 0;
        for limit in 0..turns {
            let clock = SimulatedClock::new(limit as i64).with_step(1);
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
    let module = compile(CANCELLED);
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
    let full = for_many(60, |mut random| {
        let (limit, count) = (1 + random.below(6), 1 + random.below(20));
        let module = compile(&with_limit(limit, count));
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
    let limits = Limits::default();
    let module = |count: usize| compile(&very_many(count));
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
