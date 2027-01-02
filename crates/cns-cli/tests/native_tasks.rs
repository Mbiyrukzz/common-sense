//! Tasks in native programs take turns exactly as in the VM, and leave nothing behind, wherever
//! they are stopped. This is also so if they have no stacks, as in a browser.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[allow(dead_code)]
#[path = "common/tasks.rs"]
mod programs;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cns_vm::{Limits, SimulatedClock};

use common::Random;
use native::{Both, Outcome, Simulated, cns, in_parallel, outcome, scratch, systems, text};
use programs::{
    CANCELLED, EVERY_TURN, Network, Writer, compile, run_at, stopped_at_a_channel, very_many,
    with_tasks,
};

/// What both print, if it is the same, and nothing stops them.
fn run_both(both: &Both, simulated: Simulated) -> Result<String, String> {
    let (code, out, report) = both.run(simulated)?;
    let dir = both.dir.display();
    assert_eq!(
        (code, report.as_str()),
        (Some(0), ""),
        "{dir} {simulated:?}"
    );
    Ok(out)
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// Makes a program that watches itself, and the one for the VM.
type Make = fn(PathBuf, &str) -> Both;

#[test]
fn random_tasks_do_the_same() {
    random_tasks("random", Both::new);
}

// Only programs for browsers have tasks without stacks. Here, the C compiler of this computer stands in for theirs.
#[test]
#[cfg_attr(windows, ignore = "needs the C compiler of Linux")]
fn random_tasks_without_stacks_do_the_same() {
    random_tasks("random_without_stacks", Both::without_stacks);
}

/// `CNS_PROGRAMS` says how many, and `CNS_FIRST` which is the first.
fn random_tasks(name: &str, make: Make) {
    let number = |name| std::env::var(name).ok().map(|n| n.parse().unwrap());
    let count = number("CNS_PROGRAMS").unwrap_or(40);
    let first = number("CNS_FIRST").unwrap_or(1);
    let dir = scratch(name);
    let done = AtomicUsize::new(0);
    in_parallel(count, |i| {
        let number = first + i;
        // Spread out, as the first numbers for similar seeds are similar.
        let random = Random((number as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let source = match number % 3 {
            0 => Network::new(random).source,
            kind => with_tasks(&Writer::program(random, kind == 1)),
        };
        let limits = Limits {
            budget: Some(200_000),
            ..Limits::default()
        };
        if run_at(&compile(&source), &limits, None, &SimulatedClock::new(0))
            .1
            .is_some()
        {
            // Calls of calls in loops can add up to very many.
            return Ok(());
        }
        let folder = dir.join(number.to_string());
        std::fs::create_dir(&folder).unwrap();
        let both = make(folder, &source);
        for seed in [None].into_iter().chain((0..15).map(Some)) {
            let simulated = Simulated {
                seed,
                ..Simulated::default()
            };
            run_both(&both, simulated)?;
        }
        std::fs::remove_dir_all(both.dir).unwrap();
        done.fetch_add(1, Ordering::Relaxed);
        Ok(())
    });
    let done = done.into_inner();
    println!("{done} of {count} programs do the same");
    assert!(done * 3 >= count * 2, "only {done} of {count} programs");
}

/// Prints something after each call that can be stopped. Whoever goes on after that shows it.
const LOUD: &str = r#"
fn pause(turns: Int) {
    for i in 0..turns { sleep(Duration.microseconds(1)) }
}
fn both(turns: Int) {
    pause(turns)
    print("half")
    pause(turns)
}
fn count(turns: Int) -> Int {
    both(turns)
    print("counted")
    return turns
}
fn loud() {
    var sum = 0
    for i in 0..4 {
        sum += count(i)
        print("${i} ${sum}")
    }
    scope {
        for i in 0..3 { spawn both(i) }
        both(2)
        print("in the scope")
    }
    print("after the scope")
}
fn main() {
    let limit = Time.now() - Time.from_unix(0)
    scope {
        let task = spawn loud()
        print(task.wait_at_most(limit))
    }
    print("end")
}
"#;

/// Sorting and files also count for the end of a turn. And there is a task that waits with a String
/// that it wants to send.
const BUSY: &str = r#"
fn sorts(name: String) {
    for i in 0..12 {
        var all: List<Int> = []
        for n in 0..50 { all.push(n * 7 % 50) }
        all.sort()
        print("${name} ${i} ${all[i]}")
    }
}
fn writes(name: String) {
    for i in 0..600 {
        let _ = File.append("busy.txt", ".")
        if i % 50 == 0 { print("${name} ${i}") }
    }
}
fn sends(to: Channel<String>) {
    for i in 0..5 { to.send("text ${i}") }
}
fn busy() {
    let texts: Channel<String> = Channel.new(1)
    scope {
        for name in ["a", "b"] {
            spawn sorts(name)
            spawn writes("${name} writes")
        }
        spawn sends(texts)
        for i in 0..5 {
            sleep(Duration.microseconds(5))
            match texts.receive() {
                Some(text) => print(text)
                None => print("nothing")
            }
        }
    }
}
fn main() {
    let limit = Time.now() - Time.from_unix(0)
    scope {
        let task = spawn busy()
        print(task.wait_at_most(limit))
    }
    print("end")
}
"#;

#[test]
fn a_task_can_be_stopped_at_every_turn() {
    stopped_at_every_turn("stopped", Both::new);
}

#[test]
#[cfg_attr(windows, ignore = "needs the C compiler of Linux")]
fn a_task_without_a_stack_can_be_stopped_at_every_turn() {
    stopped_at_every_turn("stopped_without_stacks", Both::without_stacks);
}

/// With every look at the clock, a time limit comes closer. So with each number, it stops a task
/// at another turn.
fn stopped_at_every_turn(name: &str, make: Make) {
    let dir = scratch(name);
    let mut programs = vec![EVERY_TURN.to_string(), LOUD.to_string()];
    if !systems::is_web() {
        // It has files.
        programs.push(BUSY.to_string());
    }
    for victim in ["source", "relay", "sink"] {
        programs.push(stopped_at_a_channel(victim, 1));
        programs.push(stopped_at_a_channel(victim, 2));
    }
    let next = AtomicUsize::new(0);
    in_parallel(programs.len(), |i| {
        let folder = dir.join(i.to_string());
        std::fs::create_dir(&folder).unwrap();
        let both = make(folder, &programs[i]);
        let mut random = Random(i as u64 + 1);
        for _ in 0..3 {
            let seed = Some(random.next() >> 1);
            for now in 0..120 {
                let simulated = Simulated {
                    now,
                    step: 1,
                    seed,
                    ..Simulated::default()
                };
                let out = run_both(&both, simulated)?;
                if out.starts_with("done\n") || out.lines().any(|line| line == "true") {
                    break;
                }
                next.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(())
    });
    let stopped = next.into_inner();
    println!("stopped {stopped} times");
    assert!(stopped > 1_000, "only stopped {stopped} times");
}

#[test]
fn cancelled_tasks_leave_nothing_behind() {
    cancelled(&Both::new(scratch("cancelled"), CANCELLED));
}

#[test]
#[cfg_attr(windows, ignore = "needs the C compiler of Linux")]
fn cancelled_tasks_without_stacks_leave_nothing_behind() {
    let dir = scratch("cancelled_without_stacks");
    cancelled(&Both::without_stacks(dir, CANCELLED));
}

fn cancelled(both: &Both) {
    in_parallel(8, |i| {
        let seed = i.checked_sub(1).map(|seed| seed as u64);
        let simulated = Simulated {
            seed,
            ..Simulated::default()
        };
        let out = run_both(both, simulated)?;
        assert_eq!(out, "6000\n");
        Ok(())
    });
}

/// Builds a program as everybody does, and runs it.
fn run(name: &str, source: &str, options: &[&str]) -> Outcome {
    let dir = scratch(name);
    let (program, native) = (dir.join("main.cns"), dir.join("main"));
    std::fs::write(&program, source).unwrap();
    let args = ["build", "--native", "-o", path(&native), path(&program)];
    let output = cns(&[&args, options].concat());
    assert!(output.status.success(), "{}", text(&output.stderr));
    outcome(&Command::new(&native).output().unwrap())
}

fn done(out: &str) -> Outcome {
    (Some(0), out.to_string(), String::new())
}

#[test]
fn as_many_tasks_as_are_allowed() {
    let most = Limits::default().max_tasks;
    let few = ["--tasks", "5"];
    assert_eq!(run("many", &very_many(most), &[]), done("done\n"));
    assert_eq!(run("few", &very_many(5), &few), done("done\n"));

    // None of these ends, so it does not matter how long it takes to start them.
    let endless = |count: usize| {
        let wait = "let own: Channel<Int> = Channel.new(1)\n    let _ = own.receive()";
        very_many(count).replace("sleep(Duration.seconds(1))", wait)
    };
    for (name, count, options) in [("too_many", most + 1, &[][..]), ("too_few", 6, &few)] {
        let (code, out, report) = run(name, &endless(count), options);
        assert_eq!((code, out.as_str()), (Some(3), ""), "{report}");
        assert!(report.starts_with("[R0019]"), "{report}");
        // With one less, they all wait.
        let (code, _, report) = run(name, &endless(count - 1), options);
        assert_eq!(code, Some(3));
        assert!(report.starts_with("[R0017]"), "{report}");
    }
}

/// Each task has less room for calls than the first one. A program that needs more is stopped,
/// and does not crash.
#[test]
fn a_task_can_call_deep_but_not_too_deep() {
    let source = "
        fn deep(n: Int, text: String) -> Int {
            if n == 0 { return text.len() }
            return deep(n - 1, \"${text.len() + n}\") + 1
        }
        fn main() {
            scope {
                let a = spawn deep(3000, \"\")
                let b = spawn deep(MORE, \"\")
                print(a.wait() + b.wait())
            }
        }";
    let fits = source.replace("MORE", "3000");
    assert_eq!(run("deep", &fits, &[]), done("6002\n"));
    let too_deep = source.replace("MORE", "1000000");
    let (code, out, report) = run("too_deep", &too_deep, &[]);
    assert_eq!((code, out.as_str()), (Some(3), ""));
    assert!(report.starts_with("[R0003]"), "{report}");

    // The library also needs some of it, at any depth.
    let source = "
        fn deep(n: Int, text: String) -> Int {
            let parts = match text.parse_json() {
                Ok(json) => \"${json}\".len()
                Err(_) => 0
            }
            if parts == 0 { return 0 }
            return deep(n + 1, text) + parts
        }
        fn main() {
            var text = \"1\"
            for _ in 0..100 { text = \"[${text}]\" }
            scope { spawn deep(0, text) }
        }";
    let (code, _, report) = run("library", source, &[]);
    assert_eq!(code, Some(3), "{report}");
    assert!(report.starts_with("[R0003]"), "{report}");
}

/// As in the VM, but with the clock of this computer.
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
    let start = Instant::now();
    assert_eq!(run("time", source, &[]), done("110\nfalse\nfalse\n"));
    assert!(start.elapsed() >= Duration::from_millis(80));
}
