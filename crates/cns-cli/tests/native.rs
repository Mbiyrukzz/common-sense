//! Native programs do the same as the VM.
//!
//! Each program is built twice: as `cns build --native` does it, and from the C, so that it
//! watches its own memory and stops at anything that C leaves open.

#[allow(dead_code)]
mod common;
#[path = "common/programs.rs"]
mod programs;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cns_bytecode::{Kind, Native};
use programs::random_program;

/// Where these tests keep object files. Nothing is there when they start.
static CACHE: LazyLock<PathBuf> = LazyLock::new(|| scratch("cache"));

fn cns(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cns"))
        .args(args)
        .env("XDG_CACHE_HOME", &*CACHE)
        .output()
        .expect("cns should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A folder that is empty.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("native")
        .join(name);
    // Left over from the last time.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The exit code, the output and the report of a program. How many calls fit is different, so
/// a report about too many is cut off after the first one.
fn result(output: &Output) -> (Option<i32>, String, String) {
    let mut report = text(&output.stderr);
    if report.starts_with("[R0003]") {
        report = report.lines().take(2).collect::<Vec<_>>().join("\n");
    }
    (output.status.code(), text(&output.stdout), report)
}

/// Calls the C compiler such that the program watches itself.
fn compile_watched(args: &[&Path]) -> Result<(), String> {
    let output = Command::new("cc")
        .args(["-std=gnu11", "-O1", "-w", "-DCNS_WATCH"])
        .args(["-fsanitize=undefined", "-fsanitize-trap=undefined"])
        .args(["-fno-strict-aliasing", "-ffp-contract=off"])
        .args(args)
        .output()
        .unwrap();
    match output.status.success() {
        true => Ok(()),
        false => Err(format!("C does not compile:\n{}", text(&output.stderr))),
    }
}

/// The C that is the same for all programs.
static COMMON: LazyLock<PathBuf> = LazyLock::new(|| {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../cns-runtime/src/cns.c");
    let object = scratch("common").join("cns.o");
    compile_watched(&["-c".as_ref(), &source, "-o".as_ref(), &object]).unwrap();
    object
});

/// Makes a program that watches itself from the C in a folder.
fn build_watched(folder: &Path, out: &Path) -> Result<(), String> {
    let files = std::fs::read_dir(folder).unwrap();
    let files = files.map(|file| file.unwrap().path());
    let is_c = |file: &PathBuf| file.extension().is_some_and(|extension| extension == "c");
    let mut files: Vec<PathBuf> = files.filter(is_c).collect();
    files.retain(|file| !file.ends_with("cns.c"));
    files.extend([COMMON.clone(), folder.join("cns_runtime.o")]);
    let mut args: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    args.extend(["-o".as_ref(), out, "-lm".as_ref()]);
    compile_watched(&args)
}

#[derive(Debug, PartialEq)]
enum Checked {
    Same,
    /// It needs something that native programs do not have yet.
    NotYet,
    /// It has errors, or needs an option of `cns run`.
    Other,
}

/// Compares a native program with the VM. `folder` is for files, and `memory` has options that
/// both understand.
fn check(
    program: &Path,
    folder: &Path,
    budget: Option<&str>,
    memory: &[&str],
) -> Result<Checked, String> {
    let path = program.to_str().unwrap();
    let mut args = vec!["run"];
    args.extend(budget.iter().flat_map(|&budget| ["--budget", budget]));
    args.extend(memory);
    args.push(path);

    let native = folder.join("native");
    let build = |rest: &[&str]| cns(&[&["build", path], memory, rest].concat());
    let built = build(&["--native", "-o", native.to_str().unwrap()]);
    if !built.status.success() {
        let report = text(&built.stderr);
        let codes = report.lines().filter(|line| line.starts_with("[E"));
        let all_missing = codes.clone().all(|line| line.starts_with("[E0701]"));
        return match (built.status.code(), codes.count() > 0) {
            (Some(1), true) if all_missing => Ok(Checked::NotYet),
            (Some(1), true) if !cns(&["check", path]).status.success() => Ok(Checked::Other),
            _ => Err(format!("does not build:\n{report}")),
        };
    }
    let wanted = result(&cns(&args));
    if wanted.2.starts_with("[R0006]") {
        return Ok(Checked::Other);
    }
    let found = result(&Command::new(&native).output().unwrap());
    if found != wanted {
        return Err(format!("in the VM:\n{wanted:?}\nnative:\n{found:?}"));
    }

    let written = build(&["--c", folder.to_str().unwrap()]);
    assert!(written.status.success(), "{}", text(&written.stderr));
    let watched = folder.join("watched");
    build_watched(folder, &watched)?;
    let found = result(&Command::new(&watched).output().unwrap());
    if found != wanted {
        return Err(format!(
            "in the VM:\n{wanted:?}\nnative and watched:\n{found:?}"
        ));
    }
    std::fs::remove_file(native).unwrap();
    std::fs::remove_file(watched).unwrap();
    Ok(Checked::Same)
}

/// Calls `run` with every number below `count`, several at a time, and collects the errors.
fn in_parallel(count: usize, run: impl Fn(usize) -> Result<(), String> + Sync) {
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    if let Err(error) = run(i) {
                        failures.lock().unwrap().push(error);
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    let shown: Vec<&String> = failures.iter().take(3).collect();
    let shown = shown.iter().map(|error| format!("{error}\n"));
    assert!(
        failures.is_empty(),
        "{} failed, such as\n{}",
        failures.len(),
        shown.collect::<String>()
    );
}

/// All test programs and examples, by the file they start with.
fn programs() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut programs = Vec::new();
    for folder in ["tests/conformance", "tests/speed", "examples"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let starts = [path.join("src/main.cns"), path.join("main.cns")];
            if path.is_dir() {
                programs.extend(starts.into_iter().find(|start| start.is_file()));
            } else if path.extension().is_some_and(|extension| extension == "cns") {
                programs.push(path);
            }
        }
    }
    programs.sort();
    programs
}

#[test]
fn every_program_does_the_same() {
    let programs = programs();
    let dir = scratch("programs");
    let (same, not_yet) = (AtomicUsize::new(0), AtomicUsize::new(0));
    in_parallel(programs.len(), |i| {
        let program = &programs[i];
        let source = std::fs::read_to_string(program).unwrap();
        let options = source
            .lines()
            .find_map(|line| line.strip_prefix("// options: "));
        let options: Vec<&str> = options.unwrap_or_default().split(' ').collect();
        let memory = match options[..] {
            [""] => &[],
            ["--memory", _] => &options[..],
            _ => return Ok(()),
        };
        let folder = dir.join(i.to_string());
        std::fs::create_dir(&folder).unwrap();
        let checked = check(program, &folder, None, memory);
        let checked = checked.map_err(|error| format!("{}: {error}", program.display()))?;
        match checked {
            Checked::Same => same.fetch_add(1, Ordering::Relaxed),
            Checked::NotYet => not_yet.fetch_add(1, Ordering::Relaxed),
            Checked::Other => 0,
        };
        Ok(())
    });
    let (same, not_yet) = (same.into_inner(), not_yet.into_inner());
    println!("{same} programs do the same, {not_yet} need what is missing");
    // With more in native programs, this can only go up.
    assert!(same >= 113, "only {same} programs");
}

/// `CNS_PROGRAMS` says how many, and `CNS_FIRST` which is the first.
#[test]
fn random_programs_do_the_same() {
    let number = |name| std::env::var(name).ok().map(|n| n.parse().unwrap());
    let count = number("CNS_PROGRAMS").unwrap_or(40);
    let first = number("CNS_FIRST").unwrap_or(1);
    let dir = scratch("random");
    let (same, stopped) = (AtomicUsize::new(0), AtomicUsize::new(0));
    in_parallel(count, |i| {
        let seed = first + i;
        let folder = dir.join(seed.to_string());
        std::fs::create_dir(&folder).unwrap();
        let program = folder.join("main.cns");
        std::fs::write(&program, random_program(seed as u64)).unwrap();
        let checked = check(&program, &folder, Some("1000000"), &[]);
        let checked = checked.map_err(|error| format!("{}: {error}", program.display()))?;
        if checked == Checked::NotYet {
            return Err(format!("{} needs too much", program.display()));
        }
        if checked == Checked::Same {
            same.fetch_add(1, Ordering::Relaxed);
            let run = cns(&["run", program.to_str().unwrap()]);
            stopped.fetch_add(usize::from(!run.status.success()), Ordering::Relaxed);
        }
        std::fs::remove_dir_all(folder).unwrap();
        Ok(())
    });
    let (same, stopped) = (same.into_inner(), stopped.into_inner());
    println!("{same} of {count} programs do the same, and {stopped} of these are stopped");
    // The others have errors, as the ones that write them do not know all rules.
    assert!(same * 2 >= count, "only {same} of {count} programs compile");
    assert!(stopped * 2 <= same, "{stopped} of {same} are stopped");
}

/// The C calls the functions in Rust as `Native` describes them, and nothing else checks that
/// they are like that.
#[test]
fn the_library_fits_the_table() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../cns-runtime/src");
    let mut source = String::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|extension| extension == "rs") {
            source += &std::fs::read_to_string(path).unwrap();
        }
    }
    // Those in `for_c!`, on one line each.
    let functions = source.split("    fn cns_").skip(1);
    let functions: Vec<(String, String)> = functions
        .map(|rest| rest.split(" {\n").next().unwrap())
        .filter(|head| !head.contains(';'))
        .map(|head| {
            let head = head.split_whitespace().collect::<Vec<_>>().join(" ");
            let (name, types) = head.split_once('(').unwrap();
            let (params, result) = types.rsplit_once(')').unwrap();
            let params = params.trim_matches([',', ' ']).split(", ");
            let params = params.filter_map(|param| Some(param.split_once(": ")?.1));
            let result = result.strip_prefix(" -> ").unwrap_or("()");
            let types = params.collect::<Vec<_>>().join(", ");
            (name.to_string(), format!("({types}) -> {result}"))
        })
        .collect();

    let mut found = 0;
    for &native in Native::ALL {
        let (params, results) = (native.params(), native.results());
        let made = |kind: Kind| match kind {
            Kind::Int => "i64",
            Kind::Float => "f64",
            Kind::Bool => "bool",
            Kind::Str => "*mut Text",
            Kind::Strs | Kind::JsonList => "*mut List",
            Kind::JsonMap => "*mut Map",
            _ => "?",
        };
        let given = |kind: Kind| match kind {
            Kind::Str => "Str",
            Kind::Strs => "Strs",
            Kind::JsonList => "Jsons",
            Kind::JsonMap => "JsonFields",
            _ => made(kind),
        };
        let lists = results
            .iter()
            .filter(|kind| matches!(made(**kind), "*mut List" | "*mut Map"));
        let mut types: Vec<String> = lists.map(|_| "*const ListKind".to_string()).collect();
        types.extend(params.iter().map(|&kind| given(kind).to_string()));
        let result = match results {
            [kind] => made(*kind),
            _ => {
                types.extend(results.iter().map(|&kind| format!("&mut {}", made(kind))));
                "()"
            }
        };
        // `ToUpper` has the name `cns_to_upper`.
        let mut name = String::new();
        for c in format!("{native:?}").chars() {
            if c.is_uppercase() && !name.is_empty() {
                name.push('_');
            }
            name.extend(c.to_lowercase());
        }
        if let Some((_, types_there)) = functions.iter().find(|(known, _)| *known == name) {
            let wanted = format!("({}) -> {result}", types.join(", "));
            assert_eq!(*types_there, wanted, "{native:?}");
            found += 1;
        }
    }
    assert_eq!(found, functions.len(), "some are not in the table");
    assert!(found >= 75);
}

#[test]
fn text_arrives_as_it_was() {
    let dir = scratch("text");
    let chars = (1..=0x2ff).chain([0x20ac, 0x1f600, 0xffff, 0x10ffff]);
    let chars = chars.filter_map(char::from_u32);
    let chars = chars.filter(|c| !matches!(c, '\n' | '\r' | '"' | '\\' | '$'));
    let mut source = "fn main() {\n".to_string();
    // Each next to a digit and a `?`, which could change what it means in C.
    for part in chars.collect::<Vec<char>>().chunks(40) {
        let line: String = part.iter().flat_map(|c| [*c, '7', '?', '?', '/']).collect();
        source += &format!("    print(\"{line}\")\n");
    }
    source += "    print(\"\\n\\t\\r\\0\\\"\\\\\\$ */ /* // ${1} %s %d\")\n";
    source += "    assert(\"*/ \\\\\" == \"??/\")\n}\n";
    let program = dir.join("main.cns");
    std::fs::write(&program, source).unwrap();
    assert_eq!(check(&program, &dir, None, &[]), Ok(Checked::Same));
}

/// The exit code, stdout and stderr of `cns build` in a folder.
fn build(dir: &Path, args: &[&str], cc: Option<&str>) -> (i32, String, String) {
    build_with(dir, args, cc, &CACHE)
}

fn build_with(dir: &Path, args: &[&str], cc: Option<&str>, cache: &Path) -> (i32, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cns"));
    command.arg("build").args(args).current_dir(dir);
    command.env("XDG_CACHE_HOME", cache);
    if let Some(cc) = cc {
        command.env("CC", cc);
    }
    let output = command.output().unwrap();
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    (output.status.code().unwrap(), out, err)
}

#[test]
fn where_a_program_goes() {
    let dir = common::folder(
        "native",
        &[
            ("hello.cns", "fn main() { print(\"hello\") }"),
            ("shop/common.toml", &common::needs("shop", &[])),
            ("shop/src/main.cns", "fn main() { print(\"shop\") }"),
        ],
    );
    let ok = |out: &str| (0, format!("wrote {out}\n"), String::new());
    let run = |path: &str| text(&Command::new(dir.join(path)).output().unwrap().stdout);

    assert_eq!(build(&dir, &["--native", "hello.cns"], None), ok("hello"));
    assert_eq!(run("hello"), "hello\n");
    let args = ["--native", "hello.cns", "-o", "other.bin"];
    assert_eq!(build(&dir, &args, None), ok("other.bin"));
    assert_eq!(run("other.bin"), "hello\n");
    // The same source always gives the same program.
    let bytes = |path: &str| std::fs::read(dir.join(path)).unwrap();
    assert!(bytes("hello") == bytes("other.bin"));
    let shop = dir.join("shop");
    assert_eq!(build(&shop, &["--native"], None), ok("shop"));
    assert_eq!(run("shop/shop"), "shop\n");

    let (code, out, _) = build(&shop, &["--c", "made"], None);
    let made = ["cns_start.c", "main.c", "cns.c", "cns.h", "cns_runtime.o"];
    let wrote: String = made.map(|name| format!("wrote made/{name}\n")).concat();
    assert_eq!((code, out), (0, wrote));
    build_watched(&shop.join("made"), &shop.join("again")).unwrap();
    assert_eq!(run("shop/again"), "shop\n");
}

/// A project with a C compiler that writes down what it does.
struct Watched {
    dir: PathBuf,
    /// Where the object files are kept.
    cache: PathBuf,
    cc: &'static str,
}

impl Watched {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let log = "echo \"$@\" >> ../log\nexec cc \"$@\"\n";
        let project = common::needs("shop", &[]);
        let own = [("cc.sh", log), ("shop/common.toml", &project)];
        let dir = common::folder(name, &[&own, files].concat());
        let cache = dir.join("cache");
        let cc = "sh ../cc.sh";
        Watched { dir, cache, cc }
    }

    /// Changes a file of the source.
    fn change(&self, name: &str, from: &str, to: &str) {
        let path = self.dir.join("shop/src").join(name);
        let source = std::fs::read_to_string(&path).unwrap();
        assert_eq!(source.matches(from).count(), 1, "{from}");
        std::fs::write(&path, source.replace(from, to)).unwrap();
    }

    /// Builds the program, and gives what it prints and which files of C were compiled.
    fn build(&self, options: &[&str]) -> (String, String) {
        let log = self.dir.join("log");
        std::fs::write(&log, "").unwrap();
        let shop = self.dir.join("shop");
        let args = [&["--native"], options].concat();
        let (code, _, err) = build_with(&shop, &args, Some(self.cc), &self.cache);
        assert_eq!((code, err.as_str()), (0, ""));
        let log = std::fs::read_to_string(log).unwrap();
        let compiled = log.lines().filter_map(|line| {
            let mut words = line.split(' ');
            words.find(|word| *word == "-c")?;
            Path::new(words.next()?).file_stem()?.to_str()
        });
        let mut compiled: Vec<&str> = compiled.collect();
        compiled.sort_unstable();
        let output = Command::new(shop.join("shop")).output().unwrap();
        assert!(output.status.success(), "{}", text(&output.stderr));
        (text(&output.stdout), compiled.join(" "))
    }

    fn object_files(&self) -> Vec<PathBuf> {
        let files = std::fs::read_dir(self.cache.join("cns/native")).unwrap();
        let files = files.map(|file| file.unwrap().path());
        let is_object = |file: &PathBuf| file.extension().is_some_and(|end| end == "o");
        files.filter(is_object).collect()
    }
}

/// Two files with the same name, and functions that are called from other files.
const PARTS: &[(&str, &str)] = &[
    (
        "shop/src/main.cns",
        "import prices\nimport parts/prices as parts\n\nfn main() {\n    \
         print(\"${prices.sum(3)} ${parts.sum(4)} ${prices.double(5)}\")\n}\n",
    ),
    (
        "shop/src/prices.cns",
        "pub fn sum(count: Int) -> Int {\n    var sum = 0\n    \
         for i in 0..count { sum += i }\n    return sum\n}\n\n\
         pub fn double(price: Int) -> Int { return price * 2 }\n",
    ),
    (
        "shop/src/parts/prices.cns",
        "pub fn sum(count: Int) -> Int {\n    var sum = 0\n    \
         for i in 0..count { sum += i * 100 }\n    return sum\n}\n",
    ),
];

#[test]
fn only_what_changed_is_compiled_again() {
    let shop = Watched::new("native_again", PARTS);
    let built = |options: &[&str], prints: &str, compiles: &str| {
        let (printed, compiled) = shop.build(options);
        assert_eq!((printed.trim_end(), &*compiled), (prints, compiles));
    };
    built(&[], "3 600 10", "cns cns_start main prices prices_2");
    let program = || std::fs::read(shop.dir.join("shop/shop")).unwrap();
    let first = program();
    built(&[], "3 600 10", "");
    assert!(program() == first);
    built(&["--memory", "5"], "3 600 10", "cns_start");

    shop.change("prices.cns", "sum += i }", "sum += i + 1 }");
    built(&[], "6 600 10", "prices");
    // New functions, types and texts change nothing for the other files.
    let new = "pub struct Price { name: String, all: List<Int> }\n\n\
               fn price(count: Int) -> Price {\n    var all: List<Int> = []\n    \
               for i in 0..count { all.push(i) }\n    return Price { name: \"new\", all: all }\n}\n\n\
               pub fn sum(count: Int) -> Int {\n    var sum = price(count).all.len()\n";
    let old = "pub fn sum(count: Int) -> Int {\n    var sum = 0\n";
    shop.change("prices.cns", old, new);
    built(&[], "9 600 10", "main prices");
    shop.change("prices.cns", "\"new\"", "\"newer\"");
    built(&[], "9 600 10", "prices");
    // Small functions are copied to where they are called.
    shop.change("prices.cns", "price * 2", "price * 3");
    built(&[], "9 600 15", "main");
    shop.change("parts/prices.cns", "(count: Int)", "(count: Int, by: Int)");
    shop.change("parts/prices.cns", "i * 100", "i * by");
    shop.change("main.cns", "parts.sum(4)", "parts.sum(4, 10)");
    built(&[], "9 60 15", "main prices_2");
    shop.change("main.cns", "}\n", "}\n// The end.\n");
    built(&[], "9 60 15", "");
}

#[test]
fn what_is_kept_fits() {
    let mut shop = Watched::new("native_fits", PARTS);
    let all = "cns cns_start main prices prices_2";
    assert_eq!(shop.build(&[]).1, all);
    // The compiler has other options, which are written in `CC`.
    shop.cc = "sh ../cc.sh -DOTHER";
    assert_eq!(shop.build(&[]).1, all);
    assert_eq!(shop.build(&[]).1, "");
    // A debugger has to find the files of this program, and not those of the other one.
    let mut other = Watched::new("native_fits_too", PARTS);
    other.cache = shop.cache;
    assert_eq!(other.build(&[]).1, "main prices prices_2");
}

#[test]
fn what_is_kept_can_be_lost() {
    let all = "cns cns_start main prices prices_2";
    let is_all = |shop: &Watched, compiles: &str| {
        let built = shop.build(&[]);
        assert_eq!(built, ("3 600 10\n".to_string(), compiles.to_string()));
    };
    let mut shop = Watched::new("native_lost", PARTS);
    is_all(&shop, all);
    assert_eq!(shop.object_files().len(), 5);
    // As after a power cut.
    for file in shop.object_files() {
        let bytes = std::fs::read(&file).unwrap();
        std::fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
    }
    is_all(&shop, all);
    is_all(&shop, "");
    std::fs::remove_dir_all(&shop.cache).unwrap();
    is_all(&shop, all);
    is_all(&shop, "");

    // Without a place for them, it only takes longer.
    shop.cache = shop.dir.join("cc.sh");
    is_all(&shop, all);
    is_all(&shop, all);
}

#[test]
fn what_nobody_uses_goes_away() {
    let shop = Watched::new("native_old", PARTS);
    shop.build(&[]);
    let folder = shop.cache.join("cns/native");
    let set_age = |path: &Path, days: u64| {
        let file = std::fs::File::options().append(true).open(path).unwrap();
        let time = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
        file.set_modified(time).unwrap();
    };
    let old = "a".repeat(64) + ".o";
    let half = "b".repeat(64) + ".12.part";
    let used = "c".repeat(64) + ".o";
    // The last two are not from `cns`.
    let names = [&*old, &half, &used, "notes.o", "notes.txt"];
    for name in names {
        std::fs::write(folder.join(name), "").unwrap();
        set_age(&folder.join(name), if name == used { 29 } else { 31 });
    }
    let left = || names.map(|name| folder.join(name).exists());
    // It looks once a day.
    assert_eq!(shop.build(&[]).1, "");
    assert_eq!(left(), [true; 5]);
    // Using them makes them young again.
    let objects = shop.object_files();
    let objects = objects.iter().filter(|file| {
        let name = file.file_name().unwrap().to_str().unwrap();
        !names.contains(&name)
    });
    let objects: Vec<&PathBuf> = objects.collect();
    objects.iter().for_each(|file| set_age(file, 29));
    assert_eq!(shop.build(&[]).1, "");
    for file in objects {
        let age = std::fs::metadata(file).unwrap().modified().unwrap();
        assert!(age.elapsed().unwrap_or_default() < Duration::from_secs(24 * 60 * 60));
    }
    set_age(&folder.join("tidied"), 2);
    assert_eq!(shop.build(&[]).1, "");
    assert_eq!(left(), [false, false, true, true, true]);
}

#[test]
fn what_can_go_wrong_when_building() {
    let tasks = "import std/http\n\nfn main() {\n    scope {\n        let one = spawn two()\n        \
                 let other = spawn two()\n        print(one.wait() + other.wait())\n    }\n}\n\n\
                 fn two() -> Int { return 2 }\n";
    let dir = common::folder(
        "native_errors",
        &[
            ("hello.cns", "fn main() { print(1) }"),
            ("tasks.cns", tasks),
            ("wrong.cns", "fn main() { print(x) }"),
            ("folder/notes.txt", ""),
            ("hello.cns.d/notes.txt", ""),
        ],
    );
    let fails = |args: &[&str], cc: Option<&str>, code: i32, says: &str| {
        let (found, out, err) = build(&dir, args, cc);
        assert_eq!((found, out.as_str()), (code, ""), "{args:?}: {err}");
        assert!(err.contains(says), "{args:?} should say `{says}`:\n{err}");
        err
    };
    let hello = ["--native", "hello.cns"];
    fails(
        &hello,
        Some("no-such-compiler"),
        2,
        "there is no `no-such-compiler`",
    );
    fails(&hello, Some("false"), 2, "`false` failed");
    assert!(!dir.join("hello").exists());
    let args = ["--native", "hello.cns", "-o", "folder"];
    fails(
        &args,
        None,
        2,
        "folder is a folder; name another file with -o",
    );
    let args = ["--native", "hello.cns", "-o", "hello.cns"];
    fails(&args, None, 2, "the output would overwrite the input");
    let args = ["--native", "--c", "made", "hello.cns"];
    fails(&args, None, 2, "--c only writes C");
    let args = ["--memory", "1", "hello.cns"];
    fails(&args, None, 2, "--memory is for --native and --c");
    let args = ["--native", "--memory", "some", "hello.cns"];
    fails(&args, None, 2, "invalid memory size `some`");
    let wrong = fails(&["--native", "wrong.cns"], None, 1, "wrong.cns:1:19");
    assert!(!wrong.contains("E0701"));

    // Each thing that is missing is reported once, at the first place that needs it.
    let missing = fails(&["--native", "tasks.cns"], None, 1, "[E0701]");
    assert!(missing.contains("native programs cannot use tasks yet"));
    assert!(missing.contains("tasks.cns:4:5"));
    assert!(missing.contains("1 error\n"));

    assert_eq!(build(&dir, &["hello.cns"], None).0, 0);
    let args = ["--native", "hello.csbc"];
    fails(&args, None, 2, "a native program is made from the source");
}

/// Every other test fixes the clock, which native programs cannot.
#[test]
fn the_clock_is_that_of_the_computer() {
    let dir = scratch("clock");
    let program = dir.join("clock.cns");
    let source = "fn main() {\n    let now = Time.now()\n    print(now.to_unix())\n    \
                  print(Time.from_unix(now.to_unix()).date() == now.date())\n}\n";
    std::fs::write(&program, source).unwrap();
    let native = dir.join("clock");
    let args = [
        "build",
        "--native",
        program.to_str().unwrap(),
        "-o",
        native.to_str().unwrap(),
    ];
    assert!(cns(&args).status.success());
    let seconds = || {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.unwrap().as_secs()
    };
    let before = seconds();
    let output = Command::new(&native).output().unwrap();
    let after = seconds();
    let shown = text(&output.stdout);
    let (now, same) = shown.trim().split_once('\n').unwrap();
    assert!((before..=after).contains(&now.parse().unwrap()), "{now}");
    assert_eq!(same, "true");
}

/// What is not used any more does not count, and what is used does, for all kinds of objects.
#[test]
fn a_program_has_as_much_memory_as_it_should() {
    let source = r#"
fn numbers(count: Int) -> List<Int> {
    var numbers: List<Int> = []
    for i in 0..count { numbers.push(i) }
    return numbers
}

fn texts(count: Int) -> List<String> {
    var texts: List<String> = []
    for i in 0..count { texts.push("text ${i}") }
    return texts
}

fn main() {
    // All of these together are many times as much as there is.
    for i in 0..200 {
        var shared = numbers(10_000)
        let before = copy(shared)
        shared.push(i)
        let some = [texts(1_000), texts(1_000)]
        print("${before.len()} ${shared.len()} ${some[1].len()}")
    }
    var all: List<List<String>> = []
    for i in 0..MOST { all.push(texts(1_000)) }
    print("fine")
}
"#;
    let dir = scratch("memory");
    // A text takes up between 40 and 100 bytes, so 20,000 fit and 100,000 do not.
    for (most, fits) in [("20", true), ("100", false)] {
        let program = dir.join("main.cns");
        std::fs::write(&program, source.replace("MOST", most)).unwrap();
        let checked = check(&program, &dir, None, &["--memory", "4"]);
        assert_eq!(checked, Ok(Checked::Same));
        let output = cns(&["run", "--memory", "4", program.to_str().unwrap()]);
        assert_eq!(output.status.success(), fits);
    }
}

/// As in `./program | head -1`.
#[test]
fn a_reader_that_goes_away_is_no_error() {
    let source = "fn main() { for i in 0..1000000 { print(i) } }";
    let dir = common::folder("native_pipe", &[("many.cns", source)]);
    assert_eq!(build(&dir, &["--native", "many.cns"], None).0, 0);
    let mut program = Command::new(dir.join("many"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(program.stdout.take());
    let output = program.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stderr), "");
}
