//! `cns test`: runs the tests of a program, each of them as simulated runs of its own.

use std::io;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use cns_bytecode::{FuncIdx, VerifiedModule};
use cns_system::databases::TemporaryFolder;
use cns_system::test_servers::TestServer;
use cns_vm::Limits;

use crate::simulation::{SEED_TIME, Simulation, fault_lines};
use crate::{Failure, print_all};

/// How many seeds each test gets, if nobody says anything else.
const SEEDS: u64 = 100;
/// The same for a test with faults. Only some of the requests go wrong, so it takes more.
const SEEDS_WITH_FAULTS: u64 = 1_000;

/// As much as the first thread of a program has.
const STACK: usize = 8 << 20;

pub struct Test {
    /// The module that it is in.
    pub module: String,
    pub name: String,
    pub has_faults: bool,
    pub func: FuncIdx,
}

/// Which seeds to try.
#[derive(Clone, Copy)]
pub enum Seeds {
    Usual,
    /// From 1 up to this one.
    UpTo(u64),
    Only(u64),
}

/// How to run tests.
#[derive(Clone, Copy)]
pub struct How<'a> {
    pub module: &'a VerifiedModule,
    pub limits: &'a Limits,
    pub seeds: Seeds,
}

/// What only one thread can use.
struct Own {
    folder: Rc<TemporaryFolder>,
    server: Option<Rc<TestServer>>,
}

impl Own {
    fn new(server: Option<Rc<TestServer>>) -> Self {
        let folder = Rc::new(TemporaryFolder::new(true));
        Own { folder, server }
    }
}

enum Verdict {
    Passed,
    Stopped {
        seed: u64,
        /// False if any other seed would have done the same.
        by_seed: bool,
    },
}

/// Runs all of these tests, and shows them in this order. `file` is the one that was named, if any.
pub fn run(
    tests: &[Test],
    how: How,
    file: Option<&Path>,
    server: Option<Rc<TestServer>>,
) -> Result<(), Failure> {
    let own = Own::new(server);
    // There is only one connection for looking after the server.
    if own.server.is_some() {
        return show(tests, how, file, &own, |index| {
            how.judge(&tests[index], &own)
        });
    }
    let next = &AtomicUsize::new(0);
    let (send, receive) = mpsc::channel();
    let cores = thread::available_parallelism().map_or(1, usize::from);
    thread::scope(|scope| {
        for _ in 0..cores.min(tests.len()) {
            let send = send.clone();
            let work = move || {
                let own = Own::new(None);
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(test) = tests.get(index) else {
                        return;
                    };
                    // If nobody listens any more, the command is over.
                    if send.send((index, how.judge(test, &own))).is_err() {
                        return;
                    }
                }
            };
            let thread = thread::Builder::new().stack_size(STACK);
            let thread = thread.spawn_scoped(scope, work);
            thread.map_err(|e| format!("cannot start a thread: {e}"))?;
        }
        // Otherwise there would be no end if a thread fails.
        drop(send);
        let mut known: Vec<Option<Result<Verdict, Failure>>> = Vec::new();
        known.resize_with(tests.len(), || None);
        show(tests, how, file, &own, |index| {
            loop {
                if let Some(verdict) = known[index].take() {
                    return verdict;
                }
                let (index, verdict) = receive.recv().expect("the threads do all tests");
                known[index] = Some(verdict);
            }
        })
    })
}

impl How<'_> {
    fn simulation<'s>(&'s self, test: &Test, own: &Own) -> Simulation<'s> {
        Simulation {
            module: self.module,
            entry: test.func,
            limits: self.limits,
            args: &[],
            now: SEED_TIME,
            faults: test.has_faults,
            folder: Rc::clone(&own.folder),
            server: own.server.clone(),
        }
    }

    /// Runs a test until a seed stops it.
    fn judge(&self, test: &Test, own: &Own) -> Result<Verdict, Failure> {
        let simulation = self.simulation(test, own);
        let seeds = match self.seeds {
            Seeds::Usual if test.has_faults => 1..=SEEDS_WITH_FAULTS,
            Seeds::Usual => 1..=SEEDS,
            Seeds::UpTo(last) => 1..=last,
            Seeds::Only(seed) => seed..=seed,
        };
        for seed in seeds {
            let run = simulation.run(Some(seed), &mut io::sink(), &Rc::default());
            simulation.check_server()?;
            let by_seed = run.has_used_seed;
            if run.result.is_err() {
                return Ok(Verdict::Stopped { seed, by_seed });
            }
            if !by_seed {
                break;
            }
        }
        Ok(Verdict::Passed)
    }

    /// Runs a test once more, and shows everything. The same seed always gives the same run.
    fn repeat(&self, test: &Test, own: &Own, seed: u64) -> Result<(), Failure> {
        let simulation = self.simulation(test, own);
        let run = simulation.run(Some(seed), &mut io::stdout().lock(), &Rc::default());
        simulation.check_server()?;
        let mut lines = Vec::new();
        if let Err(trap) = &run.result {
            lines.push(trap.report(false, cns_syntax::is_std));
        }
        if !run.faults.is_empty() {
            lines.push(fault_lines("`with faults`", &run.faults));
        }
        print_all(
            &lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>(),
        )
    }
}

/// Shows what comes out of each test, as soon as this is known for those before it as well.
fn show(
    tests: &[Test],
    how: How,
    file: Option<&Path>,
    own: &Own,
    mut verdict: impl FnMut(usize) -> Result<Verdict, Failure>,
) -> Result<(), Failure> {
    let mut stopped = 0;
    for (index, test) in tests.iter().enumerate() {
        // So one can see which test never ends.
        print_all(&format!("{}: {} ... ", test.module, test.name))?;
        match verdict(index)? {
            Verdict::Passed => {
                print_all("ok\n")?;
                if let Seeds::Only(seed) = how.seeds {
                    how.repeat(test, own, seed)?;
                }
            }
            Verdict::Stopped { seed, by_seed } => {
                stopped += 1;
                let with = match by_seed {
                    true => format!(" with seed {seed}"),
                    false => String::new(),
                };
                print_all(&format!("stopped{with}\n"))?;
                how.repeat(test, own, seed)?;
                let seed = by_seed.then_some(seed);
                print_all(&to_repeat(test, seed, file, own.server.is_some()))?;
            }
        }
    }
    let count = tests.len();
    let plural = if count == 1 { "" } else { "s" };
    let result = match (stopped, count) {
        (0, 1) => "1 test passed".to_string(),
        (0, _) => format!("all {count} tests passed"),
        (1, _) => format!("1 of {count} test{plural} was stopped"),
        _ => format!("{stopped} of {count} tests were stopped"),
    };
    print_all(&format!("{result}\n"))?;
    match stopped {
        0 => Ok(()),
        _ => Err(Failure::Trapped),
    }
}

/// How to do the same again, and an empty line after that.
fn to_repeat(test: &Test, seed: Option<u64>, file: Option<&Path>, has_server: bool) -> String {
    let mut command = "cns test".to_string();
    if let Some(seed) = seed {
        command += &format!(" --seed {seed}");
    }
    if let Some(file) = file {
        command += &format!(" {}", for_shell(&file.to_string_lossy()));
    }
    command += &format!(" {}", for_shell(&test.name));
    let server = if has_server {
        "\nThis also needs the same --database"
    } else {
        ""
    };
    format!("To repeat it, use: {command}{server}\n\n")
}

/// Writes a text so that a shell takes it as one word that means itself.
fn for_shell(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+,:@%=".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_string();
    }
    if !text.contains(['"', '$', '`', '\\', '!']) {
        return format!("\"{text}\"");
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_reach_the_command_again() {
        for (text, wanted) in [
            ("src/orders.cns", "src/orders.cns"),
            ("nobody pays twice", "\"nobody pays twice\""),
            ("it's sold", "\"it's sold\""),
            ("costs $5", "'costs $5'"),
            ("it's `x`", r"'it'\''s `x`'"),
        ] {
            assert_eq!(for_shell(text), wanted);
        }
    }
}
