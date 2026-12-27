//! Runs that can be repeated exactly.

use std::io::{self, Write};
use std::rc::Rc;

use cns_bytecode::{FuncIdx, VerifiedModule};
use cns_system::databases::{SimulatedDatabases, TemporaryFolder};
use cns_system::disk::SimulatedDisk;
use cns_system::say;
use cns_system::test_servers::TestServer;
use cns_vm::{
    Databases, DatabasesWithFaults, Exit, Host, Limits, Line, NoInput, SimulatedClock,
    SimulatedNetwork, Trap,
};

use crate::{Failure, show_result};

/// What the clock first shows with `--seed`, if there is no `--now`: the start of
/// 2000.
pub const SEED_TIME: i64 = 946_684_800_000_000;

/// How many changed files and faults to show after a simulated run.
const MAX_LINES: usize = 10;

/// Runs a program in a way that can be repeated exactly.
pub struct Simulation<'a> {
    pub module: &'a VerifiedModule,
    /// The function that it starts with.
    pub entry: FuncIdx,
    pub limits: &'a Limits,
    /// What the program gets as its arguments.
    pub args: &'a [String],
    /// What the clock shows first.
    pub now: i64,
    /// Whether some requests and calls to databases go wrong.
    pub faults: bool,
    /// For copies of databases.
    pub folder: Rc<TemporaryFolder>,
    /// For databases on a server.
    pub server: Option<Rc<TestServer>>,
}

/// What happened in a simulated run.
pub struct Run {
    pub result: Result<Exit, Trap>,
    /// All that went wrong because of `faults`.
    pub faults: Vec<Line>,
    /// False if the run would have been the same with any other seed.
    pub has_used_seed: bool,
}

impl Simulation<'_> {
    pub fn run(&self, seed: Option<u64>, out: &mut dyn Write, disk: &Rc<SimulatedDisk>) -> Run {
        let server = self.server.as_ref();
        let simulated = SimulatedDatabases::new(seed.unwrap_or(0), disk, &self.folder, server);
        let simulated = Rc::new(simulated);
        let databases: Rc<dyn Databases> = Rc::<SimulatedDatabases>::clone(&simulated);
        let clock = Rc::new(SimulatedClock::new(self.now));
        let (network, faulty) = match seed.filter(|_| self.faults) {
            None => (SimulatedNetwork::default(), None),
            Some(seed) => {
                let (databases, clock) =
                    (Rc::clone(&databases), Rc::<SimulatedClock>::clone(&clock));
                let faulty = DatabasesWithFaults::new(seed, databases, clock);
                (SimulatedNetwork::with_faults(seed), Some(Rc::new(faulty)))
            }
        };
        let host = Host {
            out,
            clock: &*clock,
            disk: &**disk,
            env: &cns_system::variable,
            args: self.args,
            input: &NoInput,
            network: &network,
            databases: match &faulty {
                Some(faulty) => Rc::<DatabasesWithFaults>::clone(faulty),
                None => databases,
            },
            failed: None,
            seed,
        };
        let outcome = cns_vm::run_from(self.entry, self.module, self.limits, host);
        let mut faults = network.faults();
        faults.extend(faulty.iter().flat_map(|faulty| faulty.faults()));
        faults.sort_by_key(|(time, _)| *time);
        Run {
            result: outcome.result,
            faults,
            has_used_seed: outcome.had_tasks || self.faults || simulated.has_used_seed(),
        }
    }

    /// If something is wrong with the server, a run says nothing about the program.
    pub fn check_server(&self) -> Result<(), Failure> {
        let problem = self.server.as_ref().and_then(|server| server.problem());
        problem.map_or(Ok(()), |why| Err(Failure::Other(why)))
    }

    /// Runs the program once, and shows everything.
    pub fn show(&self, seed: Option<u64>) -> Result<(), Failure> {
        let disk = Rc::<SimulatedDisk>::default();
        let run = self.run(seed, &mut io::stdout().lock(), &disk);
        let result = show_result(run.result);
        let changes = disk.changes();
        if !changes.is_empty() {
            let mut lines = vec![
                "This run was simulated, and nothing on the disk has changed. These files would have:"
                    .to_string(),
            ];
            let shown = changes.iter().take(MAX_LINES);
            lines.extend(shown.map(|path| format!("  {path}")));
            let hidden = changes.len().saturating_sub(MAX_LINES);
            if hidden > 0 {
                lines.push(format!("  ... {hidden} more ..."));
            }
            say(&lines.join("\n"));
        }
        if !run.faults.is_empty() {
            say(&fault_lines("--faults", &run.faults));
        }
        self.check_server()?;
        result
    }

    /// Looks for a seed that stops the program, or that makes it end with another exit code than 0,
    /// starting at 1.
    pub fn try_seeds(&self, seeds: u64) -> Result<(), Failure> {
        for seed in 1..=seeds {
            let run = self.run(Some(seed), &mut io::sink(), &Rc::default());
            self.check_server()?;
            if run.result.is_ok_and(|exit| exit.parts().0 == 0) {
                continue;
            }
            // A seed always gives the same run, so there was no need to keep the output.
            let result = self.show(Some(seed));
            let faults = if self.faults { " --faults" } else { "" };
            let server = match self.server {
                Some(_) => " and the same --database",
                None => "",
            };
            say(&format!(
                "This was seed {seed}. To repeat it, use --seed {seed}{faults}{server}"
            ));
            return result;
        }
        println!("no seed from 1 to {seeds} stops the program");
        Ok(())
    }
}

/// Lines about what went wrong on purpose, without a break at the end. `why` is what asked for that.
pub fn fault_lines(why: &str, faults: &[Line]) -> String {
    let mut lines = vec![format!("This went wrong because of {why}:")];
    // The last ones are the most likely reason if the program has stopped.
    let hidden = faults.len().saturating_sub(MAX_LINES);
    if hidden > 0 {
        lines.push(format!("  ... {hidden} more ..."));
    }
    let shown = faults[hidden..].iter();
    lines.extend(shown.map(|(_, fault)| format!("  {fault}")));
    lines.join("\n")
}
