//! With `CNS_FOR=linux-arm64`, the native programs of these tests are for that system. This computer may not be able to
//! start them as they are, so a script does. See `tests/systems/run.sh`.

use std::path::Path;
use std::process::Command;

/// What `cns build --native` gets for that.
pub fn options() -> Vec<String> {
    let system = std::env::var("CNS_FOR").ok();
    let options = system.map(|system| ["--for".to_string(), system]);
    options.into_iter().flatten().collect()
}

pub fn are_wanted() -> bool {
    !options().is_empty()
}

/// Puts the script in the place of a program that was made. Everybody starts it like the program, and only it knows how.
pub fn made(program: &Path) {
    if !are_wanted() {
        return;
    }
    let real = program.with_added_extension("real");
    std::fs::rename(program, real).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/systems/start.sh");
    // If this process wrote it, others that it starts at the same time could still have it open.
    let mut copy = Command::new("cp");
    let copied = copy.arg("-p").arg(script).arg(program).status().unwrap();
    assert!(copied.success());
}
