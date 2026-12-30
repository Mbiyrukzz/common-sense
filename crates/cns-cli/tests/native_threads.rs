//! Tasks in native programs that run in several threads. Their order can be another one each time, so these tests only
//! look at what has to be the same in all of them. The programs watch themselves: they count their objects, and look
//! whether what comes from another task is marked. Each runs many times, as most mistakes would not show at once.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[allow(dead_code)]
#[path = "common/tasks.rs"]
mod programs;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use cns_vm::{Limits, SimulatedClock};

use common::Random;
use native::{Outcome, cns, compile_with, in_parallel, outcome, scratch, text, watched};
use programs::{
    CANCELLED, EVERY_TURN, Network, Writer, compile, run_at, stopped_at_a_channel, with_limit,
    with_tasks,
};

/// How often each program runs, if `CNS_TIMES` does not say it.
fn times(usual: usize) -> usize {
    let times = std::env::var("CNS_TIMES").ok();
    times.map_or(usual, |times| times.parse().unwrap())
}

/// No program here takes nearly as long. But a mistake can let threads wait for each other forever.
const AT_MOST: Duration = Duration::from_secs(60);

/// Runs a program in this many threads. With a seed, its turns are often much shorter.
fn run(program: &Path, threads: usize, seed: Option<u64>, variables: &[(&str, &str)]) -> Outcome {
    let mut command = Command::new(program);
    command.env("CNS_THREADS", threads.to_string());
    command.envs(variables.iter().copied());
    if let Some(seed) = seed {
        command.env("CNS_SEED", seed.to_string());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = command.spawn().unwrap();
    let id = child.id().to_string();
    let (is_done, done) = mpsc::channel::<()>();
    let watcher = thread::spawn(move || {
        if done.recv_timeout(AT_MOST) == Err(RecvTimeoutError::Timeout) {
            Command::new("kill").args(["-KILL", &id]).status().unwrap();
        }
    });
    let output = child.wait_with_output().unwrap();
    drop(is_done);
    watcher.join().unwrap();
    outcome(&output)
}

/// What a program prints that ends as it should.
fn is_fine(outcome: Outcome, what: &str) -> Result<String, String> {
    match outcome {
        (Some(0), out, report) if report.is_empty() => Ok(out),
        wrong => Err(format!("{what}: {wrong:?}")),
    }
}

/// Makes a program that watches itself in a folder with this name.
fn made(name: &str, source: &str) -> PathBuf {
    watched(&scratch(name), source, &[])
}

/// The same, as GCC also has to watch it: it reports each place that two threads use without something that says who is
/// first. Gives nothing if this computer cannot do that.
fn made_for_gcc(name: &str, source: &str) -> Option<PathBuf> {
    let dir = scratch(name);
    let probe = dir.join("probe.c");
    std::fs::write(&probe, "int main(void) { return 0; }").unwrap();
    let options = ["-fsanitize=thread", "-g"];
    let try_it = dir.join("probe");
    if let Err(why) = compile_with(&options, &[&probe, "-o".as_ref(), &try_it]) {
        println!("not tested, as there is no thread sanitizer: {why}");
        return None;
    }
    std::fs::remove_file(probe).unwrap();
    let program = dir.join("main.cns");
    std::fs::write(&program, source).unwrap();
    let path = |path: &Path| path.to_str().unwrap().to_string();
    let output = cns(&["build", "--c", &path(&dir), &path(&program)]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let files = std::fs::read_dir(&dir)
        .unwrap()
        .map(|file| file.unwrap().path());
    let is_code = |file: &PathBuf| file.extension().is_some_and(|end| end == "c" || end == "o");
    let files: Vec<PathBuf> = files.filter(is_code).collect();
    let made = dir.join("made");
    let mut args: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    args.extend(["-Wl,--gc-sections", "-lm", "-o"].map(Path::new));
    args.push(&made);
    compile_with(&options, &args).unwrap();
    Some(made)
}

/// A random program with tasks, and what it prints in any order, if that is always the same.
struct Program {
    source: String,
    network: Option<Network>,
    wanted: Option<String>,
}

impl Program {
    fn new(number: usize) -> Option<Program> {
        let random = Random((number as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let limits = Limits {
            budget: Some(200_000),
            ..Limits::default()
        };
        // These would sleep for seconds.
        let hurry = |source: String| {
            let source = source.replace("Duration.seconds(", "short(1_000_000 * ");
            source.replace("Duration.microseconds(", "short(")
                + "\nfn short(n: Int) -> Duration { return Duration.microseconds(n / 10_000) }\n"
        };
        if number.is_multiple_of(2) {
            let network = Network::new(random);
            let source = hurry(network.source.clone());
            return Some(Program {
                source,
                network: Some(network),
                wanted: None,
            });
        }
        let is_timed = number % 4 == 1;
        let source = with_tasks(&Writer::program(random, is_timed));
        let clock = SimulatedClock::new(0);
        let (out, trap) = run_at(&compile(&source), &limits, None, &clock);
        if trap.is_some() {
            // Calls of calls in loops can add up to very many.
            return None;
        }
        // The last line is how long it took, and whoever has a time limit does not always meet it.
        let wanted = out.lines().take(6).map(|line| format!("{line}\n"));
        Some(Program {
            source: hurry(source),
            network: None,
            wanted: (!is_timed).then(|| wanted.collect()),
        })
    }

    fn check(&self, out: &str) -> Result<(), String> {
        if let Some(network) = &self.network {
            network.check(out);
        }
        match &self.wanted {
            Some(wanted) if !out.starts_with(wanted.as_str()) => {
                Err(format!("printed\n{out}\ninstead of\n{wanted}"))
            }
            _ => Ok(()),
        }
    }
}

/// `CNS_PROGRAMS` says how many, and `CNS_FIRST` which is the first.
#[test]
fn random_programs_do_what_they_should() {
    let number = |name| std::env::var(name).ok().map(|n| n.parse().unwrap());
    let count = number("CNS_PROGRAMS").unwrap_or(32);
    let first = number("CNS_FIRST").unwrap_or(1);
    let dir = scratch("random");
    in_parallel(count, |i| {
        let number = first + i;
        let Some(program) = Program::new(number) else {
            return Ok(());
        };
        let folder = dir.join(number.to_string());
        std::fs::create_dir(&folder).unwrap();
        let made = watched(&folder, &program.source, &[]);
        for run_number in 0..times(24) {
            let threads = 2 + run_number % 4;
            let seed = (run_number % 3 != 0).then_some(run_number as u64);
            let what = format!("{} in {threads} threads, {seed:?}", folder.display());
            let out = is_fine(run(&made, threads, seed, &[]), &what)?;
            program
                .check(&out)
                .map_err(|why| format!("{what}: {why}"))?;
        }
        std::fs::remove_dir_all(folder).unwrap();
        Ok(())
    });
}

/// The program gets the limit from the environment, in microseconds.
fn with_real_limit(source: &str) -> String {
    let limit = "let limit = Time.now() - Time.from_unix(0)";
    assert_eq!(source.matches(limit).count(), 1);
    let real = "let limit = Duration.microseconds(match Env.get(\"LIMIT\") {
        Some(text) => match text.parse_int() { Some(limit) => limit, None => 0 }
        None => 0
    })";
    source.replace(limit, real)
}

/// Tasks are stopped after some microseconds, wherever they are then, while others that belong to them run in other
/// threads. Nothing may be left.
#[test]
fn tasks_can_be_stopped_at_any_moment() {
    let mut programs = vec![(EVERY_TURN.to_string(), 700)];
    for victim in ["source", "relay", "sink"] {
        programs.push((stopped_at_a_channel(victim, 1), 150));
        programs.push((stopped_at_a_channel(victim, 2), 150));
    }
    let dir = scratch("stopped");
    let made: Vec<(PathBuf, usize)> = programs
        .iter()
        .enumerate()
        .map(|(i, (source, most))| {
            let folder = dir.join(i.to_string());
            std::fs::create_dir(&folder).unwrap();
            (watched(&folder, &with_real_limit(source), &[]), *most)
        })
        .collect();
    let times = times(120);
    in_parallel(made.len() * times, |i| {
        let ((program, most), i) = (&made[i % made.len()], i / made.len());
        let limit = (i * most / times).to_string();
        let seed = (i % 2 == 0).then_some(i as u64);
        let threads = 2 + i % 3;
        let what = format!("{} after {limit}, {threads}, {seed:?}", program.display());
        let out = is_fine(run(program, threads, seed, &[("LIMIT", &limit)]), &what)?;
        match out.ends_with("end\n") {
            true => Ok(()),
            false => Err(format!("{what}: {out}")),
        }
    });
}

/// Each round stops tasks that calculate in other threads, with what they have started.
#[test]
fn cancelled_tasks_leave_nothing_behind() {
    let program = made("cancelled", &CANCELLED.replace("0..3000", "0..600"));
    let limited = made(
        "limited",
        &with_limit(3, 40).replace("milliseconds", "microseconds"),
    );
    in_parallel(times(16), |i| {
        let seed = (i % 2 == 0).then_some(i as u64);
        let out = is_fine(run(&program, 2 + i % 4, seed, &[]), "cancelled")?;
        assert_eq!(out, "1200\n");
        let out = is_fine(run(&limited, 2 + i % 4, seed, &[]), "limited")?;
        let mut active = 0;
        for line in out.lines() {
            active += if line == "+" { 1 } else { -1 };
            assert!((0..=3).contains(&active), "{out}");
        }
        assert_eq!((active, out.lines().count()), (0, 80));
        Ok(())
    });
}

/// The state of a program that goes from one task to the next, a List that all of them look at, and what they send.
const SHARED: &str = r#"
struct Stock { names: List<String>, counts: Map<String, Int> }
fn change(way: Channel<Stock>, by: Int) {
    for i in 0..40 {
        match way.receive() {
            Some(stock) => {
                var stock = stock
                let name = stock.names[(i * by) % stock.names.len()]
                stock.counts[name] = (match stock.counts.get(name) { Some(n) => n, None => 0 }) + 1
                if i % 10 == by % 10 { stock.names.push("new ${by} ${i}") }
                way.send(stock)
            }
            None => return
        }
    }
}
fn look(names: List<String>, by: Int) -> Int {
    var size = 0
    for i in 0..400 {
        let name = names[(i * by) % names.len()]
        if name.len() > 5 { size += name.len() }
        let copy = [name, "x"]
        size += copy.len()
    }
    return size
}
fn takes(way: Channel<Int>) -> Int {
    var sum = 0
    for n in way { sum += n }
    return sum
}
/// The others can find the channel empty while it is closed.
fn closes() -> Int {
    scope {
        let way: Channel<Int> = Channel.new(3)
        var all: List<Task<Int>> = []
        for _ in 0..3 { all.push(spawn takes(way)) }
        for n in 0..20 { way.send(n) }
        way.close()
        var sum = 0
        for part in all.wait_all() { sum += part }
        return sum
    }
}
fn main() {
    var sum = 0
    for _ in 0..30 { sum += closes() }
    print("${sum}")
    var names: List<String> = []
    for i in 0..50 { names.push("name ${i}") }
    scope {
        let way: Channel<Stock> = Channel.new(1)
        way.send(Stock { names: copy(names), counts: [:] })
        var looks: List<Task<Int>> = []
        for by in 1..9 { looks.push(spawn look(names, by)) }
        scope { for by in 1..9 { spawn change(way, by) } }
        match way.receive() {
            Some(stock) => {
                var all = 0
                for _, count in stock.counts { all += count }
                print("${all} ${stock.names.len()}")
            }
            None => print("nothing")
        }
        var all = 0
        for size in looks.wait_all() { all += size }
        print("${all}")
    }
}
"#;

#[test]
fn what_tasks_share_stays_right() {
    let program = made("shared", SHARED);
    let wanted = is_fine(run(&program, 1, None, &[]), "in one thread").unwrap();
    assert!(wanted.starts_with("5700\n320 82\n"), "{wanted}");
    in_parallel(times(60), |i| {
        let seed = (i % 2 == 0).then_some(i as u64);
        let out = is_fine(run(&program, 2 + i % 4, seed, &[]), "shared")?;
        assert_eq!(out, wanted);
        Ok(())
    });
}

/// GCC looks at each access to memory. The library is in Rust, so it does not see what happens there, and also not that
/// Rust has a lock for what is printed.
#[test]
fn gcc_finds_no_place_without_a_lock() {
    let sources = [
        ("gcc_shared", SHARED.to_string(), 0),
        ("gcc_every", with_real_limit(EVERY_TURN), 9_000),
        (
            "gcc_relay",
            with_real_limit(&stopped_at_a_channel("relay", 1)),
            3_000,
        ),
        ("gcc_cancelled", CANCELLED.replace("0..3000", "0..40"), 0),
    ];
    let random = (1..).filter_map(Program::new).take(6);
    let random = random
        .enumerate()
        .map(|(i, program)| (format!("gcc_{i}"), program.source, 0));
    let mut all: Vec<(String, String, usize)> = random.collect();
    all.extend(sources.map(|(name, source, most)| (name.to_string(), source, most)));
    let unseen = scratch("gcc").join("unseen");
    std::fs::write(&unseen, "race:StdoutLock\n").unwrap();
    let options = format!("suppressions={}", unseen.display());
    in_parallel(all.len(), |i| {
        let (name, source, most) = &all[i];
        let Some(program) = made_for_gcc(name, source) else {
            return Ok(());
        };
        let times = times(12);
        for i in 0..times {
            let limit = (i * most / times).to_string();
            let seed = (i % 2 == 0).then_some(i as u64);
            is_fine(
                run(
                    &program,
                    2 + i % 3,
                    seed,
                    &[("LIMIT", &limit), ("TSAN_OPTIONS", &options)],
                ),
                name,
            )?;
        }
        Ok(())
    });
}

/// This says in which thread it is, and counts without a lock.
const IN_C: &str = r#"
extern "count.c" {
    fn count(slow: Int32) -> Int32
    fn threads() -> Int32
}
fn uses_c(n: Int) -> Int {
    var sum = 0
    for _ in 0..n { sum += to_int(unsafe { count(20) }) }
    return sum
}
fn far(n: Int) -> Int { return uses_c(n) }
fn calculates(n: Int) -> Int {
    var sum = 0
    for i in 0..n { sum = (sum * 31 + i) % 1009 }
    return sum
}
fn main() {
    scope {
        for i in 0..12 {
            spawn calculates(20_000)
            spawn far(50)
        }
        for i in 0..50 { let _ = unsafe { count(20) } }
    }
    print("${unsafe { count(0) }} ${unsafe { threads() }}")
}
"#;

const COUNT: &str = r#"
#include <pthread.h>
static volatile int number, known;
static pthread_t first;
int count(int slow) {
    if (!known) { known = 1; first = pthread_self(); }
    if (known && !pthread_equal(first, pthread_self())) known = 2;
    int seen = number;
    for (volatile int i = 0; i < slow; i++) {}
    number = seen + 1;
    return 1;
}
int threads(void) { return known; }
"#;

/// While the first thread is in C for long, the others do everything else: what `main` has just started, what waits for
/// a value from it, and what only one thread knew of that waited for a certain time.
const LONG_IN_C: &str = r#"
extern "rests.c" {
    fn rests(milliseconds: Int32)
}
fn naps() {
    sleep(Duration.milliseconds(20))
    print("awake")
}
fn hears(way: Channel<Int>) {
    let _ = way.receive()
    print("heard")
}
fn says() { print("said") }
fn main() {
    scope {
        spawn naps()
        sleep(Duration.milliseconds(1))
        unsafe { rests(400) }
        print("1")
    }
    scope {
        let way: Channel<Int> = Channel.new(1)
        spawn hears(way)
        sleep(Duration.milliseconds(1))
        way.send(1)
        unsafe { rests(400) }
        print("2")
    }
    scope {
        spawn says()
        unsafe { rests(400) }
        print("3")
    }
}
"#;

const RESTS: &str = r#"
#include <time.h>
void rests(int milliseconds) {
    struct timespec time = {milliseconds / 1000, milliseconds % 1000 * 1000000L};
    nanosleep(&time, 0);
}
"#;

#[test]
fn the_others_go_on_while_the_first_thread_is_in_c() {
    let dir = scratch("long_in_c");
    std::fs::write(dir.join("rests.c"), RESTS).unwrap();
    let program = watched(&dir, LONG_IN_C, &[]);
    for threads in 2..5 {
        let out = is_fine(run(&program, threads, None, &[]), "long in C").unwrap();
        assert_eq!(out, "awake\n1\nheard\n2\nsaid\n3\n", "in {threads} threads");
    }
}

/// All threads have something to do and nobody is in the queue, but whoever has slept long enough still gets a turn soon.
const ALL_BUSY: &str = r#"
fn naps() {
    sleep(Duration.milliseconds(5))
    print("awake")
}
fn calculates(n: Int) {
    var sum = 0
    for i in 0..n { sum = (sum * 31 + i) % 1009 }
    print("done ${sum / 1009}")
}
fn main() {
    scope {
        spawn naps()
        for _ in 0..2 { spawn calculates(60_000_000) }
    }
}
"#;

#[test]
fn a_task_wakes_up_while_all_threads_calculate() {
    let program = made("all_busy", ALL_BUSY);
    for threads in 1..3 {
        let out = is_fine(run(&program, threads, None, &[]), "all busy").unwrap();
        let wanted = format!("awake\n{}", "done 0\n".repeat(2));
        assert_eq!(out, wanted, "in {threads} threads");
    }
}

/// Two tasks that wrote to the same raw memory at the same moment would lose some of it.
const IN_RAW: &str = r#"
import std/raw
fn adds(to: Pointer<Int>, n: Int) {
    for _ in 0..n { unsafe { to.write(0, to.read(0) + 1) } }
}
fn main() {
    let memory: Pointer<Int> = unsafe { raw.allocate(1) }
    unsafe { memory.write(0, 0) }
    scope { for i in 0..8 { spawn adds(memory, 30_000) } }
    print("${unsafe { memory.read(0) }}")
    unsafe { raw.free(memory) }
}
"#;

#[test]
fn c_and_raw_memory_stay_in_the_first_thread() {
    let dir = scratch("in_c");
    std::fs::write(dir.join("count.c"), COUNT).unwrap();
    let in_c = watched(&dir, IN_C, &[]);
    let in_raw = made("in_raw", IN_RAW);
    in_parallel(times(20), |i| {
        let seed = (i % 2 == 0).then_some(i as u64);
        let out = is_fine(run(&in_c, 2 + i % 4, seed, &[]), "in C")?;
        // The number is what the last call gives.
        assert_eq!(out, "1 1\n");
        let out = is_fine(run(&in_raw, 2 + i % 4, seed, &[]), "raw")?;
        assert_eq!(out, "240000\n");
        Ok(())
    });
}

/// The first error ends the program. There is one report, and nothing after it.
#[test]
fn an_error_in_any_thread_ends_the_program() {
    let source = r#"
fn fails(n: Int) -> Int {
    var sum = 0
    for i in 0..n * 100 { sum += i % 7 }
    print("${n} fails")
    return 10 / (sum - sum)
}
fn main() {
    scope {
        for n in 1..20 { spawn fails(n) }
        while true { }
    }
}"#;
    let program = made("fails", source);
    let stuck = r#"
fn waits(way: Channel<Int>) { let _ = way.receive() }
fn main() {
    let way: Channel<Int> = Channel.new(1)
    scope { for _ in 0..30 { spawn waits(way) } }
}"#;
    let stuck = made("stuck", stuck);
    in_parallel(times(40), |i| {
        let seed = (i % 2 == 0).then_some(i as u64);
        let (code, out, report) = run(&program, 2 + i % 4, seed, &[]);
        assert_eq!(code, Some(3), "{out}\n{report}");
        assert!(report.starts_with("[R0002]"), "{report}");
        assert_eq!(report.matches("[R0").count(), 1, "{report}");
        assert!(out.lines().all(|line| line.ends_with(" fails")), "{out}");

        let (code, out, report) = run(&stuck, 2 + i % 4, seed, &[]);
        assert_eq!((code, out.as_str()), (Some(3), ""), "{report}");
        assert!(report.starts_with("[R0017]"), "{report}");
        assert_eq!(report.matches("Also waiting:").count(), 10, "{report}");
        Ok(())
    });
}

/// The first thread only takes Lists here, as `eats` gets to raw memory, and never has to wait. So it only ever frees
/// memory, and the others need that again.
const FREES: &str = r#"
import std/raw
fn feeds(way: Channel<List<Int>>) {
    for i in 0..1_000 {
        var list: List<Int> = []
        for n in 0..4_000 { list.push(n) }
        way.send(list)
    }
    way.close()
}
fn eats(way: Channel<List<Int>>) {
    let sum: Pointer<Int> = unsafe { raw.allocate(1) }
    unsafe { sum.write(0, 0) }
    for list in way {
        var last = 0
        for _ in 0..4 { for n in list { last = (last * 31 + n) % 1009 } }
        unsafe { sum.write(0, sum.read(0) + list.len()) }
    }
    print("${unsafe { sum.read(0) }}")
    unsafe { raw.free(sum) }
}
fn main() {
    scope {
        let way: Channel<List<Int>> = Channel.new(4)
        spawn feeds(way)
        spawn eats(way)
    }
}"#;

/// The threads share the limit, and what one of them makes, another one can free.
#[test]
fn threads_share_the_memory() {
    let source = |size: &str| {
        let source = r#"
fn makes(count: Int, size: Int) -> Int {
    var sum = 0
    for i in 0..count {
        var list: List<Int> = []
        for n in 0..size { list.push(n) }
        sum += list.len()
    }
    return sum
}
fn feeds(way: Channel<List<Int>>, count: Int, size: Int) {
    for i in 0..count {
        var list: List<Int> = []
        for n in 0..size { list.push(n) }
        way.send(list)
    }
    way.close()
}
fn eats(way: Channel<List<Int>>) -> Int {
    var sum = 0
    for list in way { sum += list.len() }
    return sum
}
fn main() {
    scope {
        let way: Channel<List<Int>> = Channel.new(4)
        let made: List<Task<Int>> = [spawn makes(300, SIZE), spawn makes(300, SIZE)]
        spawn feeds(way, 300, SIZE)
        let eaten = spawn eats(way)
        var sum = eaten.wait()
        for part in made.wait_all() { sum += part }
        print("${sum}")
    }
}"#;
        source.replace("SIZE", size)
    };
    let dir = scratch("memory");
    let made = |name: &str, size: &str| {
        let folder = dir.join(name);
        std::fs::create_dir(&folder).unwrap();
        watched(&folder, &source(size), &["--memory", "4"])
    };
    // At most seven Lists at once, of up to 128 KB while they grow, and what each of the threads keeps for itself.
    let (fits, too_large) = (made("fits", "8_000"), made("large", "400_000"));
    let frees = dir.join("frees");
    std::fs::create_dir(&frees).unwrap();
    let frees = watched(&frees, FREES, &["--memory", "4"]);
    in_parallel(times(12), |i| {
        let seed = (i % 2 == 0).then_some(i as u64);
        let out = is_fine(run(&fits, 2 + i % 4, seed, &[]), "memory")?;
        assert_eq!(out, "7200000\n");
        let out = is_fine(run(&frees, 2 + i % 4, seed, &[]), "memory of others")?;
        assert_eq!(out, "4000000\n");
        let (code, out, report) = run(&too_large, 2 + i % 4, None, &[]);
        assert_eq!((code, out.as_str()), (Some(3), ""), "{report}");
        assert!(report.starts_with("[R0010]"), "{report}");
        Ok(())
    });
}

/// Without anything to turn on. How much faster it is depends on the computer, so this only looks how many threads of the
/// program calculate at the same moment. Before that, all of them have had nothing to do several times.
#[test]
#[cfg(target_os = "linux")]
fn a_program_uses_the_cores_that_it_may() {
    let source = r#"
fn calculates(n: Int) -> Int {
    var sum = 0
    for i in 0..n { sum = (sum * 31 + i) % 1009 }
    return sum
}
fn shows(n: Int) { print("${calculates(n)}") }
fn main() {
    for _ in 0..20 {
        scope { for _ in 0..16 { spawn shows(1_000) } }
        sleep(Duration.milliseconds(1))
    }
    scope { for _ in 0..16 { spawn shows(60_000_000) } }
}"#;
    let dir = scratch("cores");
    let program = dir.join("main.cns");
    let alone = dir.join("alone.cns");
    std::fs::write(&program, source).unwrap();
    // The same without tasks.
    std::fs::write(
        &alone,
        source.replace("scope", "if true").replace("spawn ", ""),
    )
    .unwrap();
    let most = |program: &Path, core: Option<&str>| {
        let native = program.with_extension("");
        let path = |path: &Path| path.to_str().unwrap().to_string();
        let output = cns(&["build", "--native", "-o", &path(&native), &path(program)]);
        assert!(output.status.success(), "{}", text(&output.stderr));
        let mut command = match core {
            Some(core) => {
                let mut command = Command::new("taskset");
                command.args(["-c", core]).arg(&native);
                command
            }
            None => Command::new(&native),
        };
        let mut child = command.stdout(Stdio::null()).spawn().unwrap();
        let first = child.id().to_string();
        let folder = format!("/proc/{first}/task");
        // One waits for the program and does nothing else.
        let calculates = |thread: &std::fs::DirEntry| {
            let state = std::fs::read_to_string(thread.path().join("stat")).unwrap_or_default();
            *thread.file_name() != *first && state.contains(") R ")
        };
        let (start, mut most) = (Instant::now(), 0);
        while start.elapsed() < Duration::from_millis(1_500) && child.try_wait().unwrap().is_none()
        {
            let threads = std::fs::read_dir(&folder).into_iter().flatten().flatten();
            most = most.max(threads.filter(calculates).count());
            thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        child.wait().unwrap();
        most
    };
    let cores = thread::available_parallelism().map_or(1, usize::from);
    assert_eq!(most(&program, None), cores);
    assert_eq!(most(&program, Some("0")), 1);
    assert_eq!(most(&alone, None), 1);
}
