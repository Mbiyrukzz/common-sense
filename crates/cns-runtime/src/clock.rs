//! The clock of a native program, and what tests change about it.

use std::sync::{LazyLock, OnceLock};

use cns_vm::{Clock, SimulatedClock};

use crate::system::{self, RealClock};

/// What a test decides, as `cns run` does with `--now` and `--seed`.
#[derive(Clone, Copy, Default)]
struct Simulated {
    /// What the clock shows first. Then it only moves if all tasks wait.
    now: Option<i64>,
    /// How far it also moves each time somebody looks.
    step: i64,
    seed: Option<u64>,
    /// Whether an error in a request ends only that one, as in a real run.
    goes_on: bool,
    /// How many threads run tasks, whatever the computer has.
    threads: Option<usize>,
}

static SIMULATED: OnceLock<Simulated> = OnceLock::new();

fn simulated() -> Simulated {
    SIMULATED.get().copied().unwrap_or_default()
}

/// The order in which tasks take turns, if a test wants a random one.
pub fn seed() -> Option<u64> {
    simulated().seed
}

/// Whether this run is one that does not use the real clock, network, files and databases.
pub fn is_simulated() -> bool {
    simulated().now.is_some()
}

/// Whether an error in a request ends only that one. In a simulated run, somebody looks for such
/// errors.
pub fn goes_on() -> bool {
    !is_simulated() || simulated().goes_on
}

/// How many threads are to run tasks: one for each core that this program may use. A simulated run has a clock that moves
/// if all tasks wait, so there it is always one.
pub fn threads() -> usize {
    let cores = || std::thread::available_parallelism().map_or(1, usize::from);
    match is_simulated() {
        true => 1,
        false => simulated().threads.unwrap_or_else(cores),
    }
}

pub fn with_clock<T>(look: impl FnOnce(&dyn Clock) -> T) -> T {
    /// All threads have the same.
    static REAL: LazyLock<RealClock> = LazyLock::new(RealClock::start);
    thread_local! {
        static SIMULATED: SimulatedClock = {
            let Simulated { now, step, .. } = simulated();
            SimulatedClock::new(now.unwrap_or(0)).with_step(step)
        };
    }
    match is_simulated() {
        true => SIMULATED.with(|clock| look(clock)),
        false => look(&*REAL),
    }
}

/// Only programs that watch themselves call this, so nobody can change another one like that.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate() {
    let number = |name: &str| system::variable(name)?.parse::<i64>().ok();
    let simulated = Simulated {
        now: number("CNS_NOW"),
        step: number("CNS_STEP").unwrap_or(0),
        seed: number("CNS_SEED").map(i64::cast_unsigned),
        goes_on: number("CNS_GOES_ON") == Some(1),
        threads: number("CNS_THREADS").and_then(|threads| threads.try_into().ok()),
    };
    let _ = SIMULATED.set(simulated);
}
