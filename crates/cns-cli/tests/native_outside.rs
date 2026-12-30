//! Native programs do the same as the VM with requests and databases: in every order of the tasks, if
//! something goes wrong outside of the program, and if there is an error in a request. Wherever that
//! is, nothing is left behind.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[allow(dead_code)]
#[path = "common/queries.rs"]
mod queries;
#[path = "common/services.rs"]
mod services;
#[allow(dead_code)]
#[path = "common/transactions.rs"]
mod transactions;

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::Random;
use native::{Both, Simulated, in_parallel, outcome, run_simulated, scratch, watched};
use services::{EXACT, FAILING, FULL, LATE, SALES, STOPPED, WORLD};

/// How many programs a test makes, and the first one. `CNS_PROGRAMS` and `CNS_FIRST` change that.
fn programs(usual: usize) -> (usize, usize) {
    let number = |name| std::env::var(name).ok().map(|n| n.parse().unwrap());
    let first = number("CNS_FIRST").unwrap_or(1);
    (number("CNS_PROGRAMS").unwrap_or(usual), first)
}

/// Different for each number, also at the beginning.
fn random(number: usize) -> Random {
    Random((number as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

/// Compares native programs with the VM. `source` writes each program, and `simulated` says how it
/// runs. Gives how often `what` is in what the programs print or report.
fn same(
    name: &str,
    (count, first): (usize, usize),
    source: impl Fn(&mut Random) -> String + Sync,
    simulated: impl Fn(&mut Random) -> Vec<Simulated> + Sync,
    what: &str,
) -> usize {
    let dir = scratch(name);
    let found = AtomicUsize::new(0);
    in_parallel(count, |i| {
        let random = &mut random(first + i);
        let folder = dir.join((first + i).to_string());
        std::fs::create_dir(&folder).unwrap();
        let both = Both::new(folder, &source(random));
        for simulated in simulated(random) {
            let (_, out, report) = both.run(simulated)?;
            let count = out.matches(what).count() + report.matches(what).count();
            found.fetch_add(count, Ordering::Relaxed);
        }
        std::fs::remove_dir_all(both.dir).unwrap();
        Ok(())
    });
    let found = found.into_inner();
    println!("{count} programs do the same, with {found} times `{what}`");
    found
}

/// The usual order, and random ones.
fn orders(random: &mut Random, count: usize) -> Vec<Simulated> {
    let seeds = (0..count).map(|_| Some(random.next() >> 1));
    let seeds = [None].into_iter().chain(seeds);
    let of = |seed| Simulated {
        seed,
        ..Simulated::default()
    };
    seeds.map(of).collect()
}

#[test]
fn random_services_do_the_same() {
    let source = |random: &mut Random| services::only(&services::services(random), "net");
    let simulated = |random: &mut Random| {
        let mut all = orders(random, 20);
        // Some with faults.
        all.iter_mut().skip(6).for_each(|one| one.faults = true);
        all
    };
    let count = programs(24);
    let faults = same("services", count, source, simulated, "simulated fault");
    assert!(faults > count.0 * 5, "there were only {faults} faults");
}

#[test]
fn an_error_ends_only_its_request() {
    let kinds = [
        "good",
        "slow",
        "none",
        "divide",
        "task",
        "assert",
        "closed",
        "status",
        "header",
        "method",
        "other",
        "while_asking",
        "server",
        "channel",
    ];
    let source = |random: &mut Random| {
        let clients = (0..5 + random.below(25)).map(|number| {
            let name = random.pick(&kinds);
            format!("spawn ask(\"{name}\", {number}), ")
        });
        let source = FAILING.replace("CLIENTS", &clients.collect::<String>());
        source.replace("MOST", "100")
    };
    let simulated = |random: &mut Random| {
        let mut all = orders(random, 25);
        // In the others, the first error is the end.
        all.iter_mut().skip(3).for_each(|one| one.goes_on = true);
        all
    };
    let count = programs(12);
    let errors = same("errors", count, source, simulated, "The server goes on");
    assert!(errors > count.0 * 100, "only {errors} requests failed");
}

/// Compares a program that stops something after some time, wherever that is. `is_done` says from what
/// it prints whether there was enough time. Gives how often there was not.
fn stopped_everywhere(
    name: &str,
    source: &str,
    faults: bool,
    is_done: impl Fn(&str) -> bool + Sync,
) -> usize {
    let both = Both::new(scratch(name), source);
    let (count, first) = programs(8);
    let stopped = AtomicUsize::new(0);
    in_parallel(count, |i| {
        let random = &mut random(first + i);
        let seed = Some(random.next() >> 1);
        let mut now = 0;
        loop {
            // With every look at the clock, the end comes closer.
            let simulated = Simulated {
                now,
                step: 1,
                seed,
                goes_on: true,
                faults,
            };
            let (code, out, report) = both.run(simulated)?;
            assert_eq!(code, Some(0), "{name} {simulated:?} {report}");
            if is_done(&out) {
                return Ok(());
            }
            stopped.fetch_add(1, Ordering::Relaxed);
            // Most of it happens early. Later on, somebody can wait for many seconds.
            now += 1 + random.below(25) as i64 + now / 30;
        }
    });
    let stopped = stopped.into_inner();
    println!("{name}: stopped {stopped} times");
    assert!(stopped > count * 20, "{name}: only {stopped} times");
    stopped
}

#[test]
fn servers_and_clients_can_be_stopped_at_every_turn() {
    let source = WORLD.to_string() + STOPPED;
    let is_done = |out: &str| !out.starts_with("stopped\n");
    stopped_everywhere("stopped", &source, false, is_done);
    stopped_everywhere("stopped_with_faults", &source, true, is_done);
}

#[test]
fn a_request_can_be_late_at_every_turn() {
    let is_done = |out: &str| !out.contains("503");
    stopped_everywhere("late", &(WORLD.to_string() + LATE), false, is_done);
    let asks = [
        "sleep", "end", "holds", "fail", "tasks", "wrong", "", "sleep", "tasks",
    ];
    let asks = asks.map(|path| format!("spawn get(\"{path}\"), "));
    let sales = SALES.replace("CLIENTS", &asks.concat());
    stopped_everywhere("late_sales", &sales, false, is_done);
}

/// Each task has its own stack, so nobody else notices.
#[test]
fn a_request_can_call_too_deep() {
    let clients = (0..12).map(|number| {
        let name = ["good", "recursion", "slow"][number % 3];
        format!("spawn ask(\"{name}\", {number}), ")
    });
    let source = FAILING.replace("CLIENTS", &clients.collect::<String>());
    let dir = scratch("deep");
    let program = watched(&dir, &source.replace("MOST", "100"), &[]);
    in_parallel(8, |i| {
        let simulated = Simulated {
            seed: Some(i as u64),
            goes_on: true,
            ..Simulated::default()
        };
        let (code, out, report) = run_simulated(&program, &dir, simulated);
        assert_eq!(code, Some(0), "{report}");
        let wanted = (0..12).map(|number| match number % 3 {
            1 => "500 \n".to_string(),
            _ => format!("200 {number} 2\n"),
        });
        assert_eq!(out, wanted.collect::<String>() + "200 1 2\nend 1\n");
        Ok(())
    });
}

/// Runs a program with little memory, and gives what it prints and at which places requests failed. A
/// native program needs other sizes than the VM, so nothing can compare them. But it has to go on, and
/// free everything, wherever in a request there is not enough. Gives nothing if that was elsewhere.
fn run_full(
    program: &Path,
    dir: &Path,
    simulated: Simulated,
) -> Option<(Vec<String>, Vec<String>)> {
    let (code, out, report) = run_simulated(program, dir, simulated);
    let goes_on = "The server goes on\n";
    let errors = report.matches("[R0010]").count();
    assert_eq!(errors, report.matches('[').count(), "{report}");
    if code == Some(3) {
        assert!(!report.ends_with(goes_on), "{simulated:?} {report}");
        return None;
    }
    assert_eq!(code, Some(0), "{simulated:?} {report}");
    assert_eq!(errors, report.matches(goes_on).count(), "{report}");
    let lines: Vec<&str> = report.lines().collect();
    let first = |two: &[&str]| two[0].starts_with("[R0010]").then(|| two[1].to_string());
    let places = lines.windows(2).filter_map(first).collect();
    Some((out.lines().map(str::to_string).collect(), places))
}

#[test]
fn memory_can_run_out_anywhere() {
    let dir = scratch("full");
    let program = watched(&dir, FULL, &["--memory", "1"]);
    let all = Mutex::new((0, BTreeSet::new()));
    in_parallel(1_600, |i| {
        let simulated = Simulated {
            now: 930_000 + i as i64 * 41,
            seed: Some(i as u64),
            goes_on: true,
            ..Simulated::default()
        };
        let Some((answers, places)) = run_full(&program, &dir, simulated) else {
            return Ok(());
        };
        assert_eq!(answers.len(), 7, "{simulated:?} {answers:?}");
        let is_right = |line: &&String| line.starts_with("200 [\"5 12");
        let right = answers.iter().filter(is_right).count();
        assert_eq!(right + places.len(), 6, "{simulated:?} {answers:?}");
        let mut all = all.lock().unwrap();
        all.0 += places.len();
        all.1.extend(places);
        Ok(())
    });
    let (failed, places) = all.into_inner().unwrap();
    println!("{failed} requests failed, at {} places", places.len());
    // Some of them are only found once in all runs, so a few bytes more in one object can change how many there are.
    assert!(failed > 1_000 && places.len() > 20, "{failed} {places:#?}");
}

/// Before each step, a certain number of bytes is left, and in each run a few more. So the memory runs
/// out in the middle of every step: between two results of a call, or between two parts of a Map.
#[test]
fn memory_can_run_out_after_every_byte() {
    let dir = scratch("exact");
    let program = watched(&dir, EXACT, &["--memory", "1"]);
    let steps = [
        "headers", "text", "send", "rows", "change", "begin", "map", "remove",
    ];
    // How often each of them worked.
    let worked = steps.map(|_| AtomicUsize::new(0));
    let runs = 800;
    in_parallel(runs, |i| {
        let simulated = Simulated {
            now: i as i64,
            goes_on: true,
            ..Simulated::default()
        };
        let Some((answers, places)) = run_full(&program, &dir, simulated) else {
            // One of the servers could not even start a task.
            return Ok(());
        };
        let (answers, last) = answers.split_at(steps.len());
        // The last request has enough again.
        assert_eq!(last, ["200 true true", "end"], "{simulated:?}");
        // How many failed, and in how many of them it was the other service that had not enough. If the
        // request does not even arrive there, nobody reports that.
        let (mut failed, mut elsewhere) = (0, 0);
        for (i, answer) in answers.iter().enumerate() {
            match answer.as_str() {
                "200 true true" => {
                    worked[i].fetch_add(1, Ordering::Relaxed);
                }
                "200 false true" if i < 3 => elsewhere += 1,
                "500 " => failed += 1,
                _ => panic!("{} with {simulated:?}: {answer}", steps[i]),
            }
        }
        let possible = failed..=failed + elsewhere;
        let is_right = possible.contains(&places.len());
        assert!(is_right, "{simulated:?} {answers:?} {places:?}");
        // Removing something needs no memory.
        let removed = places.iter().find(|place| place.contains("in removed "));
        assert_eq!(removed, None, "{simulated:?}");
        Ok(())
    });
    let worked = worked.map(AtomicUsize::into_inner);
    println!("{steps:?} worked {worked:?} times");
    let is_enough = |&count: &usize| count > 10 && count < runs - 50;
    assert!(worked.iter().all(is_enough), "{worked:?}");
}

#[test]
fn random_queries_do_the_same() {
    let source = |random: &mut Random| {
        let program = queries::Program::random(random.next(), 12);
        program.with_main(1 + random.below(3))
    };
    let simulated = |random: &mut Random| orders(random, 3);
    let what = "this is not allowed";
    let count = programs(20);
    let errors = same("queries", count, source, simulated, what);
    assert!(errors > count.0, "only {errors} errors");
}

#[test]
fn random_transactions_do_the_same() {
    let source =
        |random: &mut Random| transactions::program(random.next(), transactions::For::Sqlite).0;
    let simulated = |random: &mut Random| orders(random, 12);
    let count = programs(16);
    let failed = same("transactions", count, source, simulated, "failed ");
    assert!(failed > count.0 * 10, "only {failed} failed");
}

/// In real runs, every order is possible.
#[test]
fn random_transactions_in_real_runs() {
    let dir = scratch("real_transactions");
    let (count, first) = programs(16);
    let all = Mutex::new(transactions::Seen::default());
    in_parallel(count, |i| {
        let (source, tasks) =
            transactions::program(random(first + i).next(), transactions::For::Sqlite);
        let source = source.replace("Duration.milliseconds(", "Duration.microseconds(50 * ");
        let folder = dir.join((first + i).to_string());
        std::fs::create_dir(&folder).unwrap();
        let program = watched(&folder, &source, &[]);
        let mut seen = transactions::Seen::default();
        for _ in 0..4 {
            let output = Command::new(&program).current_dir(&folder).output();
            let (code, out, report) = outcome(&output.unwrap());
            assert_eq!((code, report.as_str()), (Some(0), ""), "{out}");
            transactions::check(&out, tasks, &mut seen);
            let left = ["a.db-wal", "a.db-shm"].map(|name| folder.join(name).exists());
            assert_eq!(left, [false; 2]);
            // The next one starts with nothing. It is not there if all of it was in memory.
            let _ = std::fs::remove_file(folder.join("a.db"));
        }
        all.lock().unwrap().add(seen);
        std::fs::remove_dir_all(folder).unwrap();
        Ok(())
    });
    let seen = all.into_inner().unwrap();
    println!("{seen:?}");
    let enough = seen.committed > count * 10 && seen.failed > count && seen.stopped > count;
    assert!(enough, "{seen:?}");
}
