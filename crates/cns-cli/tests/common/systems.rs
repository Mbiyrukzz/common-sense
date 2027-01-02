//! With `CNS_FOR=linux-arm64`, the native programs of these tests are for that system. This computer may not be able to
//! start them as they are, so a script does. See `tests/systems/run.sh`.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;
use std::process::Command;

use flate2::read::GzDecoder;
use wasmparser::{Parser, Payload, Validator, WasmFeatures};

/// What `cns build --native` gets for that.
pub fn options() -> Vec<String> {
    let system = std::env::var("CNS_FOR").ok();
    let options = system.map(|system| ["--for".to_string(), system]);
    options.into_iter().flatten().collect()
}

pub fn are_wanted() -> bool {
    !options().is_empty()
}

/// Whether these are pages, which have no files, no network and no databases.
pub fn is_web() -> bool {
    std::env::var("CNS_FOR").is_ok_and(|system| system == "web")
}

/// Whether these are programs for Windows. Wine starts them on Linux.
pub fn is_windows() -> bool {
    cfg!(windows) || std::env::var("CNS_FOR").is_ok_and(|system| system.starts_with("windows-"))
}

/// The library for this system, which `cns` takes from the folder next to it.
pub fn library() -> Vec<u8> {
    let name = format!("systems/{}.a.gz", std::env::var("CNS_FOR").unwrap());
    let file = std::fs::File::open(Path::new(env!("CARGO_BIN_EXE_cns")).with_file_name(name));
    let mut library = Vec::new();
    let unpacked = GzDecoder::new(file.unwrap()).read_to_end(&mut library);
    unpacked.unwrap();
    // What it was made from comes after it.
    let end = library
        .windows(12)
        .rposition(|part| part == b"\ncns-library");
    library.truncate(end.unwrap());
    library
}

/// Puts the script in the place of a program that was made. Everybody starts it like the program, and only it knows how. For
/// `web`, the program is a folder.
pub fn made(program: &Path) {
    if !are_wanted() {
        return;
    }
    let page = program.join("index.html");
    if page.is_file() {
        check_page(&page);
    }
    let real = program.with_added_extension("real");
    std::fs::rename(program, real).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/systems/start.sh");
    // If this process wrote it, others that it starts at the same time could still have it open.
    let mut copy = Command::new("cp");
    let copied = copy.arg("-p").arg(script).arg(program).status().unwrap();
    assert!(copied.success());
}

/// What the first version of WebAssembly had.
const OLD: WasmFeatures = WasmFeatures::MVP;

/// Fails if an old browser would not take the program in a page.
fn check_page(page: &Path) {
    let text = std::fs::read_to_string(page).unwrap();
    // A library can have such a text too, but the program comes last.
    let (_, program) = text.rsplit_once("atob(\"").unwrap();
    let program = program.split_once('"').unwrap().0;
    let program = cns_system::from_base64(program).unwrap();
    let checked = Validator::new_with_features(OLD).validate_all(&program);
    checked.unwrap_or_else(|error| panic!("{}: {error}", page.display()));
    // No old browser can pass on 64 bits.
    let mut types = Vec::new();
    for part in Parser::new(0).parse_all(&program) {
        match part.unwrap() {
            Payload::TypeSection(all) => {
                let all = all.into_iter_err_on_gc_types();
                types.extend(all.map(|kind| format!("{:?}", kind.unwrap())));
            }
            Payload::ImportSection(imports) => {
                for import in imports.into_imports() {
                    let import = import.unwrap();
                    let wasmparser::TypeRef::Func(kind) = import.ty else {
                        panic!("{import:?}");
                    };
                    let is_library = import.module.ends_with(".js");
                    assert!(is_library || import.module == "cns", "{import:?}");
                    assert!(!types[kind as usize].contains("I64"), "{import:?}");
                }
            }
            _ => {}
        }
    }
}

/// The names of all instructions in this WebAssembly that the first version did not have.
pub fn newer(program: &[u8]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for part in Parser::new(0).parse_all(program) {
        let Payload::CodeSectionEntry(body) = part.unwrap() else {
            continue;
        };
        for instruction in body.get_operators_reader().unwrap() {
            let name = format!("{:?}", instruction.unwrap());
            let name = name.split([' ', '{']).next().unwrap().to_string();
            let is_newer = ["TruncSat", "Extend8S", "Extend16S", "Extend32S", "Memory"];
            let is_old = ["MemorySize", "MemoryGrow"].contains(&name.as_str());
            if is_newer.iter().any(|part| name.contains(part)) && !is_old {
                found.insert(name);
            }
        }
    }
    found
}

/// Removes a program, and what the script in its place starts.
pub fn remove(program: &Path) {
    std::fs::remove_file(program).unwrap();
    let real = program.with_added_extension("real");
    if real.is_dir() {
        std::fs::remove_dir_all(real).unwrap();
    } else if real.exists() {
        std::fs::remove_file(real).unwrap();
    }
}
