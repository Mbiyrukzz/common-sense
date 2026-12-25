//! The clock of a native program, and what tests change about it.

use std::sync::OnceLock;

use cns_system::RealClock;
use cns_vm::{Clock, SimulatedClock};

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

fn new_clock() -> Box<dyn Clock> {
    let Simulated { now, step, .. } = simulated();
    match now {
        Some(now) => Box::new(SimulatedClock::new(now).with_step(step)),
        None => Box::new(RealClock::start()),
    }
}

pub fn with_clock<T>(look: impl FnOnce(&dyn Clock) -> T) -> T {
    thread_local! {
        static CLOCK: Box<dyn Clock> = new_clock();
    }
    CLOCK.with(|clock| look(&**clock))
}

/// Only programs that watch themselves call this, so nobody can change another one like that.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn cns_simulate() {
    let number = |name: &str| std::env::var(name).ok()?.parse::<i64>().ok();
    let simulated = Simulated {
        now: number("CNS_NOW"),
        step: number("CNS_STEP").unwrap_or(0),
        seed: number("CNS_SEED").map(i64::cast_unsigned),
        goes_on: number("CNS_GOES_ON") == Some(1),
    };
    let _ = SIMULATED.set(simulated);
}
