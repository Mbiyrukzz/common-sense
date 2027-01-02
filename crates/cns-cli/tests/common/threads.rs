//! Runs native programs in several threads.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::native::{Outcome, cns, compile_with, outcome, scratch, text, watched};

/// How often each program runs, if `CNS_TIMES` does not say it.
pub fn times(usual: usize) -> usize {
    let times = std::env::var("CNS_TIMES").ok();
    times.map_or(usual, |times| times.parse().unwrap())
}

/// No program here takes nearly as long. But a mistake can let threads wait for each other forever.
pub const AT_MOST: Duration = Duration::from_secs(60);

/// Runs a program in this many threads. With a seed, its turns are often much shorter.
pub fn run(
    program: &Path,
    threads: usize,
    seed: Option<u64>,
    variables: &[(&str, &str)],
) -> Outcome {
    let mut command = Command::new(program);
    command.env("CNS_THREADS", threads.to_string());
    command.envs(variables.iter().copied());
    if let Some(seed) = seed {
        command.env("CNS_SEED", seed.to_string());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = command.spawn().unwrap();
    let _in_time = InTime::new(&child);
    let output = child.wait_with_output().unwrap();
    outcome(&output)
}

/// Ends a program that takes too long, unless this is gone before.
pub struct InTime {
    is_done: Option<mpsc::Sender<()>>,
    watcher: Option<thread::JoinHandle<()>>,
}

impl InTime {
    pub fn new(child: &Child) -> InTime {
        let id = child.id().to_string();
        let (is_done, done) = mpsc::channel::<()>();
        let watcher = thread::spawn(move || {
            if done.recv_timeout(AT_MOST) == Err(RecvTimeoutError::Timeout) {
                Command::new("kill").args(["-KILL", &id]).status().unwrap();
            }
        });
        InTime {
            is_done: Some(is_done),
            watcher: Some(watcher),
        }
    }
}

impl Drop for InTime {
    fn drop(&mut self) {
        drop(self.is_done.take());
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

/// What a program prints that ends as it should.
pub fn is_fine(outcome: Outcome, what: &str) -> Result<String, String> {
    match outcome {
        (Some(0), out, report) if report.is_empty() => Ok(out),
        wrong => Err(format!("{what}: {wrong:?}")),
    }
}

/// Makes a program that watches itself in a folder with this name.
pub fn made(name: &str, source: &str) -> PathBuf {
    watched(&scratch(name), source, &[])
}

/// The same, as GCC also has to watch it: it reports each place that two threads use without something that says who is
/// first. Gives nothing if this computer cannot do that.
pub fn made_for_gcc(name: &str, source: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        println!("not tested, as there is no GCC on Windows");
        return None;
    }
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

/// What `TSAN_OPTIONS` has to be for these programs. The library is in Rust, so GCC does not see what happens there, and
/// also not which locks Rust uses for what is printed, and for its own threads for the network and databases.
pub fn options_for_gcc() -> String {
    let unseen = scratch("gcc").join("unseen");
    // What Rust sends from one thread to another is made and freed in these.
    let in_rust = ["StdoutLock", "cns_system", "cns_vm", "5alloc", "sqlite3"];
    let lines = in_rust.map(|name| format!("race:{name}\n"));
    std::fs::write(&unseen, lines.concat()).unwrap();
    format!("suppressions={}", unseen.display())
}
