//! Native programs do the same as the VM.
//!
//! Each program is built twice: as `cns build --native` does it, and from the C, so that it
//! watches its own memory and stops at anything that C leaves open.

// Some of these tests are not for Windows, and neither is what only they need.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[path = "common/programs.rs"]
mod programs;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cns_bytecode::{Kind, Native};
use native::{CACHE, Checked, build_watched, check, cns, in_parallel, scratch, systems, text};
use programs::random_program;

/// All test programs and examples, by the file they start with. With `CNS_ONLY`, those whose path contains
/// this.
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
    programs.retain(|program| !calls_c(program) && !is_the_system(program));
    if let Ok(only) = std::env::var("CNS_ONLY") {
        programs.retain(|program| program.to_string_lossy().contains(&only));
    }
    programs.sort();
    programs
}

/// The VM stops where one of these calls C, and a game would open its window. `externals.rs` and `examples.rs` are about them.
fn calls_c(program: &Path) -> bool {
    if !program.ends_with("src/main.cns") {
        return has_extern(program);
    }
    let mut files = std::fs::read_dir(program.parent().unwrap()).unwrap();
    files.any(|file| has_extern(&file.unwrap().path()))
}

/// Such a program needs a computer of its own. `bare.rs` is about them.
fn is_the_system(program: &Path) -> bool {
    let project = program.parent().unwrap().with_file_name("common.toml");
    let project = std::fs::read_to_string(project).unwrap_or_default();
    project.lines().any(|line| line == "system = \"none\"")
}

fn has_extern(file: &Path) -> bool {
    let source = std::fs::read_to_string(file).unwrap_or_default();
    source.lines().any(|line| line.starts_with("extern \""))
}

#[test]
fn every_program_does_the_same() {
    let programs = programs();
    let dir = scratch("programs");
    let same = AtomicUsize::new(0);
    in_parallel(programs.len(), |i| {
        let program = &programs[i];
        let source = std::fs::read_to_string(program).unwrap();
        let options = source
            .lines()
            .find_map(|line| line.strip_prefix("// options: "));
        let mut options: Vec<&str> = options.unwrap_or_default().split_whitespace().collect();
        let servers = ["stock/src/main.cns", "signup/src/main.cns"];
        if servers.iter().any(|server| program.ends_with(server)) {
            // A real run of these would only end when somebody stops it.
            options.extend(["--now", "2026-12-24T09:30:00Z"]);
        }
        let folder = dir.join(i.to_string());
        std::fs::create_dir(&folder).unwrap();
        let checked = check(program, &folder, &options);
        let checked = checked.map_err(|error| format!("{}: {error}", program.display()))?;
        if checked == Checked::Same {
            same.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    });
    let same = same.into_inner();
    println!("{same} programs do the same");
    // The others have errors, or need a budget.
    let is_enough = same >= 160 || std::env::var_os("CNS_ONLY").is_some();
    assert!(is_enough, "only {same} programs");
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
        let checked = check(&program, &folder, &["--budget", "1000000"]);
        let checked = checked.map_err(|error| format!("{}: {error}", program.display()))?;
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
            Kind::Str | Kind::Bytes => "*mut Text",
            Kind::Ints | Kind::Strs | Kind::JsonList | Kind::Pairs | Kind::Cells => "*mut List",
            Kind::JsonMap => "*mut Map",
            Kind::Link => "*mut Link",
        };
        let given = |kind: Kind| match kind {
            Kind::Str => "Str",
            Kind::Bytes => "Blob",
            // These are always UInt8, which take one byte each.
            Kind::Ints if native == Native::ListToBytes => "Items<u8>",
            Kind::Ints => "Items<i64>",
            Kind::Strs => "Strs",
            Kind::JsonList => "Jsons",
            Kind::JsonMap => "JsonFields",
            Kind::Pairs => "Pairs",
            Kind::Cells => "Cells",
            Kind::Link => "Option<u64>",
            _ => made(kind),
        };
        let lists = results
            .iter()
            .filter(|kind| matches!(made(**kind), "*mut List" | "*mut Map" | "*mut Link"));
        let mut types: Vec<String> = lists.map(|_| "*const ListKind".to_string()).collect();
        types.extend(params.iter().map(|&kind| given(kind).to_string()));
        // Some say whether the task has to wait.
        let can_wait = native.can_wait();
        let result = match results {
            [kind] if !can_wait => made(*kind),
            _ => {
                types.extend(results.iter().map(|&kind| format!("&mut {}", made(kind))));
                if can_wait { "bool" } else { "()" }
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
    assert_eq!(check(&program, &dir, &[]), Ok(Checked::Same));
}

/// Whoever only looks at a value leaves its count alone, as that is slow once several cores have it. What
/// the programs do does not show it.
#[test]
fn looking_does_not_count() {
    let source = r#"
struct Item {
    name: String
    tags: List<String>
}

fn has(item: Item, tag: String) -> Bool {
    for each in item.tags { if each == tag { return true } }
    return false
}

fn longest(items: List<Item>, tag: String) -> Int {
    var found = "none"
    for item in items {
        let name = item.name
        if has(item, tag) && name.len() > found.len() { found = name }
    }
    return found.len()
}

fn change(items: List<Item>) -> Int {
    var items = copy(items)
    let old = items[0].name
    items[0].name = "new"
    return old.len()
}

fn main() {
    let items = [Item { name: "a${1}", tags: ["b${2}"] }]
    print(longest(items, "b2") + change(items))
}
"#;
    let dir = scratch("looking");
    std::fs::write(dir.join("main.cns"), source).unwrap();
    assert_eq!(build(&dir, &["--c", "c", "main.cns"], None).0, 0);
    let all = std::fs::read_to_string(dir.join("c/main.c")).unwrap();
    let counts = |function: &str| {
        // Its name is also where it is declared, and where it is called.
        let name = format!("cns_f_main_{function}(");
        let mut functions = all.split("\n}\n");
        let is_it = |code: &&str| {
            let mut lines = code.lines();
            lines.any(|line| line.contains(&name) && line.ends_with(") {"))
        };
        let code = functions.find(is_it).unwrap();
        let code = &code[code.rfind(&name).unwrap()..];
        ["CNS_HELD", "cns_share", "cns_drop"].map(|word| code.matches(word).count())
    };
    assert_eq!(counts("has"), [0; 3]);
    assert_eq!(counts("longest"), [0; 3]);
    // This one looks at a name after it was replaced.
    assert_ne!(counts("change"), [0; 3]);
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

/// Zig needs to be told a few things that others do by themselves. This one is GCC, and writes down what it was told.
#[cfg(unix)]
#[test]
fn zig_can_be_the_c_compiler() {
    let files = [("main.cns", "fn main() { print(\"hello\") }")];
    let dir = common::folder("native_zig", &files);
    let script = r#"#!/bin/sh
[ "$1" != version ] || exec echo 0.17.1
echo "$*" >> said
[ "$1" = cc ] && shift
for arg; do
    shift
    case $arg in -mcpu=*|-lunwind) ;; *) set -- "$@" "$arg" ;; esac
done
exec cc "$@"
"#;
    let zig = dir.join("zig");
    std::fs::write(&zig, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&zig, std::fs::Permissions::from_mode(0o755)).unwrap();
    let zig = zig.display();
    for (args, wanted) in [
        ("", "cc -mcpu=baseline "),
        (" -mcpu=native", "cc -mcpu=native "),
    ] {
        let cc = format!("{zig} cc{args}");
        let out = (0, "wrote main\n".to_string(), String::new());
        assert_eq!(build(&dir, &["--native", "main.cns"], Some(&cc)), out);
        let output = Command::new(dir.join("main")).output().unwrap();
        assert_eq!(text(&output.stdout), "hello\n");
        let said = std::fs::read_to_string(dir.join("said")).unwrap();
        // Without this, a program would only start on processors that can do as much as this one.
        assert!(said.lines().all(|line| line.starts_with(wanted)), "{said}");
        assert!(said.lines().last().unwrap().contains(" -lunwind"), "{said}");
        std::fs::remove_file(dir.join("said")).unwrap();
    }
    let bare = dir.join("bare");
    std::fs::create_dir_all(bare.join("src")).unwrap();
    std::fs::write(bare.join("src/main.cns"), files[0].1).unwrap();
    let settings = "[package]\nname = \"bare\"\nsystem = \"none\"\nmemory = \"16 MiB\"\n";
    std::fs::write(bare.join("common.toml"), settings).unwrap();
    let (code, _, err) = build(&bare, &["--native"], Some(&format!("{zig} cc")));
    let why = "error: a program without a system needs GCC, and `CC` names Zig; leave out `CC`\n";
    assert_eq!((code, err.as_str()), (2, why));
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

    // Windows only starts something with this name.
    let usual = |name: &str| format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let hello = usual("hello");
    assert_eq!(build(&dir, &["--native", "hello.cns"], None), ok(&hello));
    assert_eq!(run("hello"), "hello\n");
    let args = ["--native", "hello.cns", "-o", "other.bin"];
    assert_eq!(build(&dir, &args, None), ok("other.bin"));
    assert_eq!(run("other.bin"), "hello\n");
    // The same source always gives the same program.
    let bytes = |path: &str| std::fs::read(dir.join(path)).unwrap();
    assert!(bytes(&hello) == bytes("other.bin"));
    let shop = dir.join("shop");
    assert_eq!(build(&shop, &["--native"], None), ok(&usual("shop")));
    assert_eq!(run("shop/shop"), "shop\n");

    let (code, out, _) = build(&shop, &["--c", "made"], None);
    let common = ["cns.c", "cns_tasks.c", "cns.h", "cns_runtime.o"];
    let made = ["cns_start.c", "main.c"].into_iter().chain(common);
    let wrote: String = made.map(|name| format!("wrote made/{name}\n")).collect();
    assert_eq!((code, out), (0, wrote));
    build_watched(&shop.join("made"), &shop.join("again")).unwrap();
    assert_eq!(run("shop/again"), "shop\n");
}

/// A project with a C compiler that writes down what it does.
#[cfg(unix)]
struct Watched {
    dir: PathBuf,
    /// Where the object files are kept.
    cache: PathBuf,
    cc: &'static str,
}

#[cfg(unix)]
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
#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn only_what_changed_is_compiled_again() {
    let shop = Watched::new("native_again", PARTS);
    let built = |options: &[&str], prints: &str, compiles: &str| {
        let (printed, compiled) = shop.build(options);
        assert_eq!((printed.trim_end(), &*compiled), (prints, compiles));
    };
    built(
        &[],
        "3 600 10",
        "cns cns_start cns_tasks main prices prices_2",
    );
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

    // Now others can have their turn while these files calculate.
    let sum = "parts.sum(4, 10)";
    shop.change("main.cns", "fn main() {\n", "fn main() {\n    scope {\n");
    shop.change("main.cns", ")}\")\n", ")}\")\n    }\n");
    let task = format!("    scope {{\n        let sum = spawn {sum}\n");
    shop.change("main.cns", "    scope {\n", &task);
    shop.change("main.cns", &format!("${{{sum}}}"), "${sum.wait()}");
    built(&[], "9 60 15", "cns_start main prices prices_2");
    shop.change("parts/prices.cns", "i * by", "i * by + 1");
    built(&[], "9 64 15", "prices_2");
}

#[cfg(unix)]
#[test]
fn what_is_kept_fits() {
    let mut shop = Watched::new("native_fits", PARTS);
    let all = "cns cns_start cns_tasks main prices prices_2";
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

#[cfg(unix)]
#[test]
fn what_is_kept_can_be_lost() {
    let all = "cns cns_start cns_tasks main prices prices_2";
    let is_all = |shop: &Watched, compiles: &str| {
        let built = shop.build(&[]);
        assert_eq!(built, ("3 600 10\n".to_string(), compiles.to_string()));
    };
    let mut shop = Watched::new("native_lost", PARTS);
    is_all(&shop, all);
    assert_eq!(shop.object_files().len(), 6);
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

#[cfg(unix)]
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
    let dir = common::folder(
        "native_errors",
        &[
            ("hello.cns", "fn main() { print(1) }"),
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
    let [missing, failing] = match cfg!(windows) {
        true => ["no-such-compiler", "false"]
            .map(|name| format!("needs Zig, and `CC` names `{name}`; leave out `CC`")),
        false => ["there is no `no-such-compiler`", "`false` failed"].map(str::to_string),
    };
    fails(&hello, Some("no-such-compiler"), 2, &missing);
    fails(&hello, Some("false"), 2, &failing);
    assert!(!dir.join("hello").exists() && !dir.join("hello.exe").exists());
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
    let args = ["--tasks", "1", "hello.cns"];
    fails(&args, None, 2, "--tasks is for --native and --c");
    let args = ["--native", "--memory", "some", "hello.cns"];
    fails(&args, None, 2, "invalid memory size `some`");
    let args = ["--native", "--tasks", "-1", "hello.cns"];
    fails(&args, None, 2, "invalid number `-1`");
    fails(&["--native", "wrong.cns"], None, 1, "wrong.cns:1:19");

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

/// Programs get environment variables as they are, whatever is in them. On Windows, one has room for 32,767 letters, and nobody can
/// give a program something that is no text.
#[test]
fn variables_and_arguments_arrive_as_they_were() {
    let dir = scratch("variables");
    let program = dir.join("env.cns");
    let source = r#"
fn main() {
    for name in ["A_TEXT", "AN_EMPTY_ONE", "A_LONG_ONE", "NO_TEXT", "NOT_THERE"] {
        match Env.get(name) { Some(value) => print("${name} ${value.len()} ${value}"), None => print("${name} none") }
    }
    for arg in Env.args() { print("<${arg}>") }
}
"#;
    std::fs::write(&program, source).unwrap();
    let native = dir.join("env");
    let (program, native) = (program.to_str().unwrap(), native.to_str().unwrap());
    let built = cns(&["build", "--native", program, "-o", native]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    let value = "postgres://me:p=ss w\u{f6}rd\n@localhost/\u{1f389}";
    let is_windows = systems::is_windows();
    let most = if is_windows { 32_000 } else { 100_000 };
    let long = "x".repeat(most);
    let (size, all) = (value.chars().count(), format!("A_LONG_ONE {most} {long}"));
    let no_text = if is_windows { "" } else { "<a\u{fffd}>\n" };
    let args = format!("<a b>\n<>\n<--seed>\n<\u{1f389}>\n<*>\n{no_text}");
    let wanted = format!(
        "A_TEXT {size} {value}\nAN_EMPTY_ONE 0 \n{all}\nNO_TEXT none\nNOT_THERE none\n{args}"
    );
    let mut in_vm = Command::new(env!("CARGO_BIN_EXE_cns"));
    in_vm.args(["run", program, "--"]);
    let mut simulated = Command::new(env!("CARGO_BIN_EXE_cns"));
    simulated.args(["run", "--seed", "1", program, "--"]);
    for mut command in [in_vm, simulated, Command::new(native)] {
        command.args(["a b", "", "--seed", "\u{1f389}", "*"]);
        command.env("A_TEXT", value).env("AN_EMPTY_ONE", "");
        command.env("A_LONG_ONE", &long).env_remove("NOT_THERE");
        #[cfg(unix)]
        if !is_windows {
            use std::os::unix::ffi::OsStrExt;
            let no_text = std::ffi::OsStr::from_bytes(b"a\xff");
            command.arg(no_text).env("NO_TEXT", no_text);
        }
        let output = command.output().unwrap();
        assert_eq!(text(&output.stdout), wanted, "{command:?}");
    }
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
        let checked = check(&program, &dir, &["--memory", "4"]);
        assert_eq!(checked, Ok(Checked::Same));
        let output = cns(&["run", "--memory", "4", program.to_str().unwrap()]);
        assert_eq!(output.status.success(), fits);
    }
}

/// A List has them one behind the other, as C does. In the VM, each takes 8 bytes.
#[test]
fn small_numbers_are_small_in_a_list() {
    let source = r#"
enum Colour { Red, Green }
struct Pixel { red: UInt8, green: UInt8, depth: Int16, colour: Colour, is_lit: Bool, size: Float32 }

fn main() {
    // 3 MB, and then 3.6 MB.
    var bytes: List<UInt8> = []
    for i in 0..3_000_000 { bytes.push(UInt8.low(i)) }
    print(bytes[2_999_999])
    bytes = []
    var pixels: List<Pixel> = []
    for i in 0..300_000 {
        pixels.push(Pixel { red: 1, green: 2, depth: -3, colour: Colour.Green, is_lit: true, size: 0.5 })
    }
    print(pixels[299_999].depth)
}
"#;
    let dir = scratch("small");
    std::fs::write(dir.join("main.cns"), source).unwrap();
    // While a List becomes larger, the old one can still be there.
    let (code, _, errors) = build(&dir, &["--native", "--memory", "11", "main.cns"], None);
    assert_eq!(code, 0, "{errors}");
    let output = Command::new(dir.join("main")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "191\n-3\n");
    let program = dir.join("main.cns");
    let output = cns(&["run", "--memory", "11", program.to_str().unwrap()]);
    assert!(!output.status.success());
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
