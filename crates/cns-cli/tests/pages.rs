//! Programs for browsers, which run in Node here. `tests/systems/run.sh web` prepares all that this needs. Without it, there is
//! nothing to do here.
//!
//! With that, `native.rs` and `native_tasks.rs` also make pages out of all test programs and random ones, and compare them
//! with the VM. Each page that a test makes has to fit to the first version of WebAssembly, see `common/systems.rs`.
#![cfg(unix)]

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/native.rs"]
mod native;
#[path = "common/pictures.rs"]
mod pictures;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use aws_lc_rs::digest;
use native::{Outcome, cns, cns_in, outcome, systems, text};

/// Builds a page out of a program in a folder, and gives what `cns` says.
fn build(dir: &Path, program: &str) -> Output {
    let (source, out) = (dir.join(program), dir.join(program).with_extension("page"));
    let (source, out) = (source.to_str().unwrap(), out.to_str().unwrap());
    cns(&["build", "--native", "-o", out, source])
}

/// Builds one that has no mistakes. `options` are for `cns build`.
fn build_with(dir: &Path, program: &str, options: &[&str]) {
    let out = dir.join(program).with_extension("page");
    let source = dir.join(program);
    let args = [source.to_str().unwrap(), "-o", out.to_str().unwrap()];
    let output = cns(&[&["build", "--native"], &args[..], options].concat());
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

/// Makes a page out of a program in `tests/systems`, and gives the folder around it.
fn build_ours(program: &str) -> PathBuf {
    let dir = common::folder(&format!("page_{program}"), &[]);
    std::fs::create_dir_all(&dir).unwrap();
    let source = systems_folder().join(program).with_extension("cns");
    let args = ["build", "--native", source.to_str().unwrap(), "-o", "page"];
    let output = cns_in(&dir, &args);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    dir
}

fn systems_folder() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap().join("tests/systems")
}

/// Opens the page in a folder with what takes the place of a browser, does there what `script` says, and gives what that prints.
/// `settings` are for `open` in `tests/systems/browser.mjs`.
fn play(dir: &Path, settings: &str, script: &str) -> String {
    let browser = systems_folder().join("browser.mjs");
    let page = dir.join("page.real/index.html");
    let script = format!(
        "import {{ open }} from {browser:?};\nconst page = open({page:?}, {{ {settings} }});\nawait page.is_ready();\n{script}"
    );
    let mut node = Command::new("node");
    let node = node.args(["--input-type=module", "-e", &script]);
    let output = node.current_dir(dir).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{}", text(&output.stdout));
    text(&output.stdout)
}

/// The same for one without mistakes, and starts it.
fn run(dir: &Path, program: &str) -> Outcome {
    let output = build(dir, program);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    start(dir, program, &[])
}

fn start(dir: &Path, program: &str, args: &[&str]) -> Outcome {
    let mut command = Command::new(dir.join(program).with_extension("page"));
    outcome(&command.args(args).output().unwrap())
}

fn done(out: &str) -> Outcome {
    (Some(0), out.to_string(), String::new())
}

/// What the page itself shows once the program is over: how often the page had its turn, and all lines. Those with an error
/// start with `wrong`.
fn shown(dir: &Path, program: &str) -> (usize, Vec<String>) {
    let output = build(dir, program);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let mut command = Command::new("node");
    command.arg(systems_folder().join("page.mjs"));
    command.arg("--shown");
    command.arg(dir.join(program).with_extension("page.real"));
    let output = command.output().unwrap();
    assert_eq!(text(&output.stderr), "");
    let shown = text(&output.stdout);
    let mut lines = shown.lines().map(str::to_string);
    let turns = lines.next().unwrap().parse().unwrap();
    (turns, lines.collect())
}

#[test]
fn a_page_shows_the_last_lines() {
    if !systems::is_web() {
        return;
    }
    let many = "fn part(list: List<Int>) -> Int { return list[3] }\n\n\
                fn main() {\n    for i in 0..3000 { print(\"line ${i} <b>&amp;\") }\n    print(\"\")\n    print(part([1]))\n}\n";
    let dir = common::folder("page_lines", &[("many.cns", many)]);
    let (_, lines) = shown(&dir, "many.cns");
    // The report counts as one, and has three.
    assert_eq!(lines.len(), 999 + 3);
    assert_eq!(lines[0], "line 2002 <b>&amp;");
    assert_eq!(lines[997], "line 2999 <b>&amp;");
    assert_eq!(lines[998], "");
    assert_eq!(
        lines[999],
        "wrong [R0008] Stopped: no element 3, as the only one is 0"
    );
    assert!(lines[1000].starts_with("  in part ("), "{lines:?}");
}

#[test]
fn a_page_goes_on_while_a_task_calculates() {
    if !systems::is_web() {
        return;
    }
    let work = "fn work() -> Int {\n    var sum = 0\n    let start = Time.now()\n    \
                while Time.now() - start < Duration.milliseconds(200) { sum += 1 }\n    return sum\n}\n\n";
    let task = "fn main() {\n    scope {\n        let sum = spawn work()\n        print(sum.wait() > 0)\n    }\n}\n";
    let alone = "fn main() { print(work() > 0) }\n";
    let files = [
        ("task.cns", format!("{work}{task}")),
        ("alone.cns", format!("{work}{alone}")),
    ];
    let files = files
        .each_ref()
        .map(|(name, source)| (*name, source.as_str()));
    let dir = common::folder("page_turns", &files);
    let (turns, lines) = shown(&dir, "task.cns");
    assert_eq!(lines, ["true"]);
    assert!((5..=60).contains(&turns), "{turns}");
    // There are no others to take turns with, so nothing counts the steps.
    assert_eq!(shown(&dir, "alone.cns"), (0, vec!["true".to_string()]));
}

#[test]
fn arguments_come_from_the_address() {
    if !systems::is_web() {
        return;
    }
    let source = r#"
fn main() -> Result<Int, String> {
    for arg in Env.args() { print("<${arg}>") }
    match Env.get("HOME") {
        Some(home) => print(home)
        None => print("no home")
    }
    match Input.line() {
        Some(line) => print(line)
        None => print("no line")
    }
    return Ok(7)
}
"#;
    let dir = common::folder("page_arguments", &[("args.cns", source)]);
    let shown = "<fast>\n<a b&c>\n<>\n<grün 😀 100%>\nno home\nno line\n";
    let ends = |out: &str| (Some(7), out.to_string(), String::new());
    assert_eq!(run(&dir, "args.cns"), ends("no home\nno line\n"));
    let args = ["fast", "a b&c", "", "grün 😀 100%"];
    assert_eq!(start(&dir, "args.cns", &args), ends(shown));
}

/// For JavaScript, half of all addresses are numbers less than 0. Nobody writes into most of this memory, so the computer does not
/// need as much.
#[test]
fn texts_can_be_far_away() {
    if !systems::is_web() {
        return;
    }
    let source = r#"
extern "most.c" {
    fn take_most() -> Bool
    fn is_far(bytes: Bytes) -> Bool
}

fn main() {
    print(unsafe { take_most() })
    for arg in Env.args() {
        print(arg)
        print(unsafe { is_far(arg.to_bytes()) })
    }
}
"#;
    // C gives less than 2 GB at once.
    let c = r#"
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
static void *most[5];
bool take_most(void) {
    for (int i = 0; i < 5; i++) {
        most[i] = malloc(500 << 20);
        if (!most[i]) return false;
    }
    return true;
}
bool is_far(const uint8_t *bytes) { return (uintptr_t)bytes > 0x80000000u; }
"#;
    let dir = common::folder("page_far", &[("far.cns", source), ("most.c", c)]);
    assert_eq!(run(&dir, "far.cns"), done("true\n"));
    let far = "far away ".repeat(10_000);
    let found = start(&dir, "far.cns", &[&far]);
    assert!(
        found == done(&format!("true\n{far}\ntrue\n")),
        "{:.300}",
        found.2
    );
}

/// Only the browser knows how many calls there can be.
#[test]
fn too_many_calls_end_the_program() {
    if !systems::is_web() {
        return;
    }
    let source = "fn down(n: Int) -> Int {\n    if n == 0 { return 0 }\n    return down(n - 1) + 1\n}\n\n\
                  fn main() {\n    print(down(5000))\n    print(down(100000000))\n}\n";
    let dir = common::folder("page_deep", &[("deep.cns", source)]);
    let (_, lines) = shown(&dir, "deep.cns");
    assert_eq!(
        lines[..2],
        ["5000", "wrong [R0003] Stopped: too many nested calls"]
    );
    assert_eq!(
        lines[2],
        format!("  in down ({}:3:12)", dir.join("deep.cns").display())
    );
    assert_eq!(
        lines.last().unwrap(),
        &format!("  in main ({}:8:11)", dir.join("deep.cns").display())
    );
}

/// The conversions to whole numbers that stop the program in the first version of WebAssembly if a number does not fit. In the newer
/// one, they give the nearest number that does. These are the names of the types, and `s` if the result can be negative.
const CONVERSIONS: [(&str, &str, char); 8] = [
    ("i32", "f32", 's'),
    ("i32", "f32", 'u'),
    ("i32", "f64", 's'),
    ("i32", "f64", 'u'),
    ("i64", "f32", 's'),
    ("i64", "f32", 'u'),
    ("i64", "f64", 's'),
    ("i64", "f64", 'u'),
];

/// Those with the sign of a smaller number: the result, and how many bits there are of it.
const SIGNS: [(u32, u32); 5] = [(32, 8), (32, 16), (64, 8), (64, 16), (64, 32)];

/// What Rust does for such a conversion.
fn converted(to: &str, from: &str, sign: char, value: f64) -> i64 {
    let small = value as f32;
    match (to, from, sign) {
        ("i32", "f32", 's') => (small as i32).into(),
        ("i32", "f32", _) => (small as u32).into(),
        ("i32", _, 's') => (value as i32).into(),
        ("i32", ..) => (value as u32).into(),
        (_, "f32", 's') => small as i64,
        (_, "f32", _) => small as u64 as i64,
        (_, _, 's') => value as i64,
        _ => value as u64 as i64,
    }
}

/// C that uses instructions which old browsers do not have. `cns` makes others out of them, and these have to do the same.
#[test]
fn newer_instructions_become_others() {
    if !systems::is_web() {
        return;
    }
    let whole = [0.0, 0.5, 0.99, 1.0, 1.5, 1e-300, 1e10, 1e300, f64::INFINITY];
    let near = [7, 8, 15, 16, 31, 32, 62, 63, 64].map(|bits| 2f64.powi(bits));
    let near = near.iter().flat_map(|&limit| {
        [
            limit.next_down(),
            limit - 1.0,
            limit,
            limit + 1.0,
            limit.next_up(),
        ]
    });
    let all = whole
        .into_iter()
        .chain(near)
        .flat_map(|value| [value, -value]);
    let values: Vec<f64> = all.chain([f64::NAN]).collect();
    let numbers: Vec<i64> = [
        0i64,
        1,
        0x7f,
        0x80,
        0xff,
        0x1ff,
        0x7fff,
        0x8000,
        0xffff,
        0x1_8000,
        0x7fff_ffff,
        0x8000_0000,
        0xffff_ffff,
        0x1_8000_0000,
        i64::MAX - 1,
    ]
    .iter()
    .flat_map(|&n| [n, !n])
    .collect();

    let bits: Vec<String> = values
        .iter()
        .map(|value| format!("{:#x}", value.to_bits()))
        .collect();
    let mut c = format!(
        "#include <stdint.h>\n#include <string.h>\n\n\
         #define NEWER __attribute__((noinline, target(\"nontrapping-fptoint,sign-ext,bulk-memory,bulk-memory-opt\")))\n\n\
         static const uint64_t values[] = {{{}}};\n\n\
         static double value(int32_t at) {{\n    double value;\n    memcpy(&value, &values[at], 8);\n    return value;\n}}\n\n",
        bits.join(", ")
    );
    let (mut names, mut converts, mut extends) = (String::new(), String::new(), String::new());
    for (to, from, sign) in CONVERSIONS {
        let (name, bits) = (format!("{to}_{from}_{sign}"), &to[1..]);
        let result = if sign == 'u' {
            format!("uint{bits}_t")
        } else {
            format!("int{bits}_t")
        };
        let float = if from == "f32" { "(float)" } else { "" };
        c += &format!(
            "NEWER int64_t {name}(int32_t at) {{ return ({result})__builtin_wasm_trunc_saturate_{sign}_{to}_{from}({float}value(at)); }}\n"
        );
        names += &format!("    fn {name}(at: Int32) -> Int\n");
        converts += &format!("        print(unsafe {{ {name}(to_int32(i)) }})\n");
    }
    for (to, from) in SIGNS {
        c += &format!(
            "NEWER int{to}_t only_{to}_{from}(int{to}_t n) {{ return (int{from}_t)n; }}\n\
             int64_t sign_{to}_{from}(int64_t n) {{ return only_{to}_{from}((int{to}_t)n); }}\n"
        );
        names += &format!("    fn sign_{to}_{from}(n: Int) -> Int\n");
        extends += &format!("        print(unsafe {{ sign_{to}_{from}(n) }})\n");
    }
    c += "NEWER void move(char *bytes, int32_t to, int32_t from, int32_t count) { memmove(bytes + to, bytes + from, count); }\n\
          NEWER void fill(char *bytes, int32_t to, int32_t value, int32_t count) { memset(bytes + to, value, count); }\n";
    let program = format!(
        r#"extern "newer.c" {{
{names}    fn move(bytes: mut Array<UInt8, 48>, to: Int32, from: Int32, count: Int32)
    fn fill(bytes: mut Array<UInt8, 48>, to: Int32, value: Int32, count: Int32)
}}

fn moves(start: Array<UInt8, 48>) -> Int {{
    var wrong = 0
    for to in 0..24 {{
        for from in 0..24 {{
            for count in 0..25 {{
                var wanted = start
                for i in 0..count {{ wanted[to + i] = start[from + i] }}
                var found = start
                unsafe {{ move(mut found, to_int32(to), to_int32(from), to_int32(count)) }}
                if found != wanted {{ wrong += 1 }}
            }}
        }}
    }}
    return wrong
}}

fn fills(start: Array<UInt8, 48>) -> Int {{
    var wrong = 0
    for to in 0..12 {{
        for count in 0..37 {{
            var wanted = start
            for i in 0..count {{ wanted[to + i] = 0xa7 }}
            var found = start
            // Only the lowest 8 bits count.
            unsafe {{ fill(mut found, to_int32(to), 0x55a7, to_int32(count)) }}
            if found != wanted {{ wrong += 1 }}
        }}
    }}
    return wrong
}}

fn main() {{
    for i in 0..{} {{
{converts}    }}
    for n in {numbers:?} {{
{extends}    }}
    var start: Array<UInt8, 48> = Array.filled(0)
    for i in 0..48 {{ start[i] = to_uint8(i * 5 + 1) }}
    print("${{moves(start)}} ${{fills(start)}}")
}}
"#,
        values.len()
    );
    let dir = common::folder("page_newer", &[("newer.cns", &program), ("newer.c", &c)]);

    // First, whether the C compiler really uses all of them.
    let object = dir.join("newer.o");
    let mut zig = Command::new("zig");
    zig.args(["cc", "-target", "wasm32-wasi", "-mcpu=mvp", "-O2", "-c"]);
    let output = zig
        .arg(dir.join("newer.c"))
        .arg("-o")
        .arg(&object)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    let found = systems::newer(&std::fs::read(object).unwrap());
    let mut wanted: BTreeSet<String> = CONVERSIONS
        .iter()
        .map(|(to, from, sign)| {
            format!(
                "{}TruncSat{}{}",
                to.to_uppercase(),
                from.to_uppercase(),
                sign.to_uppercase()
            )
        })
        .collect();
    wanted.extend(SIGNS.iter().map(|(to, from)| format!("I{to}Extend{from}S")));
    wanted.extend(["MemoryCopy", "MemoryFill"].map(str::to_string));
    assert_eq!(found, wanted);

    let mut wanted = String::new();
    for value in &values {
        for (to, from, sign) in CONVERSIONS {
            wanted += &format!("{}\n", converted(to, from, sign, *value));
        }
    }
    for n in &numbers {
        for (to, from) in SIGNS {
            let all = if to == 32 { i64::from(*n as i32) } else { *n };
            wanted += &format!("{}\n", all << (64 - from) >> (64 - from));
        }
    }
    assert_eq!(run(&dir, "newer.cns"), done(&(wanted + "0 0\n")));
}

/// What only a real C compiler for browsers says. `systems.rs` has all other errors.
#[test]
fn c_in_a_page_has_no_system() {
    if !systems::is_web() {
        return;
    }
    let calls = "extern \"c\" {\n    fn abs(n: Int32) -> Int32\n}\n\nextern \"m\" {\n    fn hypot(a: Float, b: Float) -> Float\n}\n\n\
                 extern \"parts.c\" {\n    fn length(text: String) -> Int32\n    fn each(count: Int32, call: fn(Int32) -> Int32) -> Int32\n    \
                 fn started() -> Bool\n}\n\nfn double(n: Int32) -> Int32 { return n * 2 }\n\n\
                 fn main() {\n    print(\"${unsafe { abs(-4) }} ${unsafe { hypot(3.0, 4.0) }} ${unsafe { length(\"äb\") }}\")\n    \
                 print(\"${unsafe { each(4, double) }} ${unsafe { started() }}\")\n}\n";
    let parts = "#include <string.h>\n#include <stdbool.h>\nstatic bool has_started;\n\
                 __attribute__((constructor)) static void start(void) { has_started = true; }\nbool started(void) { return has_started; }\n\
                 int length(const char *text) { return strlen(text); }\n\
                 int each(int count, int (*call)(int)) { int sum = 0; for (int i = 0; i < count; i++) sum += call(i); return sum; }\n";
    let size = "extern \"c\" {\n    fn strlen(text: String) -> UInt64\n}\n\nfn main() { print(unsafe { strlen(\"four\") }) }\n";
    let says = "extern \"say.c\" {\n    fn say(text: String)\n}\n\nfn main() { unsafe { say(\"four\") } }\n";
    let say = "#include <stdio.h>\nvoid say(const char *text) { printf(\"%s\\n\", text); }\n";
    let gone = "extern \"say.c\" {\n    fn shout(text: String)\n}\n\nfn main() { unsafe { shout(\"four\") } }\n";
    let files = [
        ("calls.cns", calls),
        ("parts.c", parts),
        ("size.cns", size),
        ("says.cns", says),
        ("say.c", say),
        ("gone.cns", gone),
    ];
    let dir = common::folder("page_c", &files);
    assert_eq!(run(&dir, "calls.cns"), done("4 5.0 3\n12 true\n"));
    for (program, code, wanted) in [
        (
            "size.cns",
            1,
            "[E0702] Error: `strlen` has other types in c\n",
        ),
        ("gone.cns", 1, "[E0702] Error: `shout` is not in say.c\n"),
        (
            "says.cns",
            2,
            "error: this program cannot run in a browser: C in it needs `fd_",
        ),
    ] {
        let output = build(&dir, program);
        let said = text(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{said}");
        assert!(said.starts_with(wanted), "{program}: {said}");
    }
}

/// Calls of a library in JavaScript. `seen` says what that has got.
const KINDS: &str = r#"
extern "kinds" {
    type Thing

    fn int(n: Int) -> Int
    fn int8(n: Int8) -> Int8
    fn int16(n: Int16) -> Int16
    fn int32(n: Int32) -> Int32
    fn uint8(n: UInt8) -> UInt8
    fn uint16(n: UInt16) -> UInt16
    fn uint32(n: UInt32) -> UInt32
    fn uint64(n: UInt64) -> UInt64
    fn float(n: Float) -> Float
    fn float32(n: Float32) -> Float32
    fn bool(is_true: Bool) -> Bool
    fn text(text: String) -> String
    fn maybe(text: Option<String>) -> Option<String>
    fn bytes(bytes: Bytes, count: Int32) -> Int
    fn point(point: Point) -> Float
    fn move(point: mut Point, by: Float32)
    fn numbers(numbers: mut Array<Int32, 4>)
    fn count(n: mut Int, is_even: mut Bool)
    fn make(thing: mut Option<Pointer<Thing>>)
    fn is_it(thing: Pointer<Thing>, other: Option<Pointer<Thing>>) -> Bool
    fn nothing()
    fn seen() -> String
}

struct Point: Layout { x: Float32, y: Float32, name: Array<UInt8, 4>, id: UInt32 }

fn was(result: String) { print("${result} for ${unsafe { seen() }}") }

fn main() {
    unsafe {
        for n in [0, -1, 9007199254740992, -9007199254740992] { was("${int(n)}") }
        for n in [-128, 127] { was("${int8(to_int8(n))}") }
        for n in [-32768, 32767] { was("${int16(to_int16(n))}") }
        for n in [-2147483648, 2147483647] { was("${int32(to_int32(n))}") }
        was("${uint8(255)} ${uint16(65535)}")
        was("${uint32(4294967295)}")
        was("${uint64(9007199254740992)}")
        for n in [0.1, -1.0e300, 0.0 / 0.0] { was("${float(n)}") }
        was("${float32(0.5)}")
        was("${bool(true)}")
        was("${bool(false)}")
        was(text("grün 😀"))
        was(text(""))
        was(match maybe(Some("there")) { Some(text) => text, None => "none" })
        was(match maybe(None) { Some(text) => text, None => "none" })
        was("${bytes("abc".to_bytes(), 3)}")
        var place = Point { x: 1.5, y: 2.0, name: [65, 66, 67, 0], id: 4000000000 }
        was("${point(place)}")
        move(mut place, 0.25)
        was("${place.x} ${place.y} ${place.name[3]} ${place.id}")
        var four: Array<Int32, 4> = [1, -2, 3, -4]
        numbers(mut four)
        was("${four[0]} ${four[1]} ${four[2]} ${four[3]}")
        var n = 7
        var is_even = false
        count(mut n, mut is_even)
        was("${n} ${is_even}")
        var thing: Option<Pointer<Thing>> = None
        make(mut thing)
        if let Some(thing) = thing { was("${is_it(thing, Some(thing))} ${is_it(thing, None)}") }
        nothing()
        was("nothing")
    }
}
"#;

const KINDS_JS: &str = r#"
// What `cns` looks for: each function that the program calls.
function kinds(page) {
    var seen = [], names = {};
    function note(value) { seen.push(typeof value + " " + value); return value; }
    var all = {
        bool: function (is_true) { return note(is_true) === 1; },
        text: function (at) { return names.last = page.keep(note(page.text(at)) + "!"); },
        maybe: function (at) { note(page.text(at)); return at && page.keep(page.text(at) + "?"); },
        bytes: function (at, count) {
            note(Array.from(new Uint8Array(page.memory(), at, count)).join());
            return count;
        },
        point: function (at) {
            var view = new DataView(page.memory(), at, 16);
            note([view.getFloat32(0, true), view.getFloat32(4, true), page.text(at + 8), view.getUint32(12, true)].join());
            return view.getFloat32(0, true) * 2;
        },
        move: function (at, by) {
            var view = new DataView(page.memory(), at, 16);
            view.setFloat32(0, view.getFloat32(0, true) + note(by), true);
            view.setUint8(11, 9);
        },
        numbers: function (at) {
            var numbers = new Int32Array(page.memory(), at, 4);
            note(numbers.join());
            numbers.reverse();
        },
        count: function (n, is_even) {
            var view = new DataView(page.memory());
            note(view.getInt32(n, true) + " " + view.getUint8(is_even));
            // It has 64 bits.
            view.setUint32(n, 2, true);
            view.setInt32(n + 4, 1, true);
            view.setUint8(is_even, 1);
        },
        make: function (to) { names.thing = page.malloc(8); new DataView(page.memory()).setUint32(to, names.thing, true); },
        is_it: function (thing, other) { note(other === 0); return thing === names.thing && other === thing; },
        nothing: function () { return "nobody asks for this"; },
        seen: function () { var all = page.keep(seen.join(" and ")); seen = []; return all; }
    };
    "int: int8: int16: int32: uint8: uint16: uint32: uint64: float: float32:".split(": ").forEach(function (name) {
        all[name.replace(":", "")] = note;
    });
    return all;
}
"#;

#[test]
fn libraries_can_be_in_javascript() {
    if !systems::is_web() {
        return;
    }
    let dir = common::folder(
        "page_kinds",
        &[("kinds.cns", KINDS), ("web/kinds.js", KINDS_JS)],
    );
    let web = dir.join("web").display().to_string();
    build_with(&dir, "kinds.cns", &["--libraries", &web]);
    let wanted = "\
0 for number 0
-1 for number -1
9007199254740992 for number 9007199254740992
-9007199254740992 for number -9007199254740992
-128 for number -128
127 for number 127
-32768 for number -32768
32767 for number 32767
-2147483648 for number -2147483648
2147483647 for number 2147483647
255 65535 for number 255 and number 65535
4294967295 for number 4294967295
9007199254740992 for number 9007199254740992
0.1 for number 0.1
-1e300 for number -1e+300
NaN for number NaN
0.5 for number 0.5
true for number 1
false for number 0
grün 😀! for string grün 😀
! for string 
there? for string there
none for string 
3 for string 97,98,99
3.0 for string 1.5,2,ABC,4000000000
1.75 2.0 9 4000000000 for number 0.25
-4 3 -2 1 for string 1,-2,3,-4
4294967298 true for string 7 0
true false for boolean false and boolean true
nothing for 
";
    assert_eq!(start(&dir, "kinds.cns", &[]), done(wanted));
}

/// Each argument makes something else go wrong.
#[test]
fn what_javascript_cannot_do_ends_the_program() {
    if !systems::is_web() {
        return;
    }
    let source = r#"
extern "wrong" {
    type Thing

    fn int(n: Int) -> Int
    fn uint64(n: UInt64) -> UInt64
    fn uint8() -> UInt8
    fn uint32() -> UInt32
    fn text() -> String
    fn thing() -> Option<Pointer<Thing>>
    fn fail(what: String)
}

fn main() {
    let what = Env.args()[0]
    print(what)
    unsafe {
        match what {
            "large" => print(int(9007199254740993))
            "small" => print(int(-9007199254740993))
            "larger" => print(uint64(18446744073709551615))
            "part" => print(int(1))
            "missing" => print(int(2))
            "far" => print(int(3))
            "sign" => print(uint32())
            "byte" => print(uint8())
            "none" => print(text())
            "place" => match thing() { Some(_) => print("there"), None => print("not there") }
            _ => fail(what)
        }
    }
}
"#;
    let library = r#"
function wrong(page) {
    function deep(n) { return deep(n + 1) + 1; }
    return {
        int: function (n) { return [0, 1.5, undefined, 1e300][n]; },
        uint64: function (n) { return n; },
        uint8: function () { return 256; },
        uint32: function () { return -1; },
        text: function () { return 0; },
        thing: function () { return 4294967296; },
        fail: function (at) {
            if (page.text(at) === "deep") return deep(0);
            if (page.text(at) === "memory") return new Uint8Array(page.memory(), at, -1);
            throw new TypeError("nobody knows `" + page.text(at) + "`");
        }
    };
}
"#;
    let dir = common::folder(
        "page_wrong",
        &[("wrong.cns", source), ("wrong.js", library)],
    );
    build_with(
        &dir,
        "wrong.cns",
        &["--libraries", &dir.display().to_string()],
    );
    let exact = "as its whole numbers are only exact up to 2^53";
    for (what, says) in [
        (
            "large",
            format!("cannot get 9007199254740993, {exact}\n  in int"),
        ),
        (
            "small",
            format!("cannot get -9007199254740993, {exact}\n  in int"),
        ),
        (
            "larger",
            format!("cannot get 18446744073709551615, {exact}\n  in uint64"),
        ),
        ("part", "gave 1.5, which is no Int\n  in int".to_string()),
        ("missing", "gave NaN, which is no Int\n  in int".to_string()),
        ("far", "gave 1e300, which is no Int\n  in int".to_string()),
        (
            "sign",
            "gave -1, which is no UInt32\n  in uint32".to_string(),
        ),
        (
            "byte",
            "gave 256, which is no UInt8\n  in uint8".to_string(),
        ),
        (
            "place",
            "gave 4294967296, which is no address\n  in thing".to_string(),
        ),
        (
            "typo",
            "has failed: TypeError: nobody knows `typo`\n  in fail".to_string(),
        ),
        (
            "memory",
            "has failed: RangeError: Invalid typed array length: -1\n  in fail".to_string(),
        ),
    ] {
        let (code, out, err) = start(&dir, "wrong.cns", &[what]);
        assert_eq!((code, out), (Some(3), format!("{what}\n")), "{err}");
        // For JavaScript, the console also has where in its own code that was.
        let report = &err[err.find("[R0040]").expect(&err)..];
        let wanted = format!("[R0040] Stopped: JavaScript {says} (");
        assert!(report.starts_with(&wanted), "{what}: {err}");
        assert!(report.contains("\n  in main ("), "{what}: {err}");
    }
    let (code, _, err) = start(&dir, "wrong.cns", &["none"]);
    assert_eq!(code, Some(3));
    assert!(
        err.starts_with("[R0028] Stopped: C gave a pointer to nothing"),
        "{err}"
    );
    let (code, _, err) = start(&dir, "wrong.cns", &["deep"]);
    assert_eq!(code, Some(3));
    assert!(
        err.starts_with("[R0003] Stopped: too many nested calls\n  in fail"),
        "{err}"
    );
}

/// `cns` only looks at the text of a library. The page finds out what is really there.
#[test]
fn a_page_looks_at_its_libraries() {
    if !systems::is_web() {
        return;
    }
    let source = "extern \"half\" {\n    fn there()\n    fn missing()\n}\n\n\
                  fn main() {\n    print(\"never\")\n    unsafe {\n        there()\n        missing()\n    }\n}\n";
    for (name, library, says) in [
        (
            "half",
            "function half(page) { return { there: function () {} }; } // missing()",
            "half.js gives no function `missing`",
        ),
        (
            "other",
            "function other(page) { return { there: function () {}, missing: 1 }; }",
            "half.js has a mistake, or no function `half`",
        ),
        (
            "throws",
            "function half(page) { throw new Error(\"not today\"); return { there: 1, missing: 1 }; }",
            "Error: not today",
        ),
    ] {
        let dir = common::folder(
            &format!("page_{name}"),
            &[("half.cns", source), ("half.js", library)],
        );
        build_with(
            &dir,
            "half.cns",
            &["--libraries", &dir.display().to_string()],
        );
        let says = format!("This browser cannot run the program: {says}\n");
        assert_eq!(
            start(&dir, "half.cns", &[]),
            (Some(2), String::new(), says),
            "{name}"
        );
    }
}

/// What somebody does in the window of `tests/systems/events.cns`. The program gets its turn every 10 milliseconds.
const EVENTS: &str = r#"
const usual = { key: "", code: "", keyCode: 0, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, repeat: false };
const key = (type, event) => page.happens(type, { ...usual, ...event });
const press = (event) => [key("keydown", event), key("keyup", event)];
const mouse = (type, clientX, clientY, event) => page.happens(type, { clientX, clientY, button: 0, buttons: 0, detail: 0, ...event });
const touch = (type, ...all) => {
    const changedTouches = all.map(([identifier, clientX, clientY, force = 0]) => ({ identifier, clientX, clientY, force }));
    return page.happens(type, { changedTouches });
};
// Prints whether the page keeps it from the browser, and then the program what it gets.
const does = (what, kept) => {
    console.log(`${what}: ${kept}`);
    page.goes_on(10);
};
page.goes_on(5);
if (!is_short) {
    does("up before down", key("keyup", { code: "KeyQ", key: "q" }));
    does("shift", key("keydown", { code: "ShiftLeft", key: "Shift", shiftKey: true }));
    does("A", key("keydown", { code: "KeyA", key: "A", shiftKey: true }));
    does("held", key("keydown", { code: "KeyA", key: "A", shiftKey: true, repeat: true }));
    does("up", [key("keyup", { code: "KeyA", key: "a" }), key("keyup", { code: "ShiftLeft", key: "Shift" })]);
    does("umlaut", press({ code: "BracketLeft", key: "ü" }));
    does("shift 1", press({ code: "Digit1", key: "!", shiftKey: true }));
    does("numbers", press({ code: "Numpad1", key: "1" }));
    does("enter", press({ code: "Enter", key: "Enter", keyCode: 13 }));
    does("F5", press({ code: "F5", key: "F5" }));
    does("ctrl W", press({ code: "KeyW", key: "w", ctrlKey: true }));
    does("unknown", press({ code: "LaunchApp1", key: "?" }));
    for (const keyCode of [13, 37, 38, 39, 40, 10009, 461]) does(`remote control ${keyCode}`, press({ keyCode }));
    does("over the window", mouse("mousemove", 400, 300));
    does("two buttons", mouse("mousemove", 408, 296, { buttons: 3 }));
    does("right", [mouse("mousedown", 408, 296, { button: 2, buttons: 2, detail: 2 }), mouse("mouseup", 408, 296, { button: 2 })]);
    does("menu", page.happens("contextmenu"));
}
does("across", [mouse("mousedown", 0, 100, { buttons: 1, detail: 1 }), mouse("mousemove", 800, 500, { buttons: 1 }), mouse("mouseup", 800, 500)]);
does("a finger", touch("touchstart", [0, 200, 200]));
does("a second one", touch("touchstart", [1, 600, 400, 0.5]));
does("both", touch("touchmove", [0, 208, 200], [1, 600, 408, 0.75]));
does("the first one", touch("touchend", [0, 208, 200]));
does("nobody", touch("touchcancel", [1, 600, 408]));
if (!is_short) {
    does("another window", [key("keydown", { code: "ArrowLeft", key: "ArrowLeft" }), page.happens("blur")]);
    does("back", page.happens("focus"));
    // While nobody sees the page, it waits.
    document.hidden = true;
    page.goes_on(1000);
    const { turns } = page;
    key("keydown", { code: "Space", key: " " });
    page.goes_on(1000);
    console.log("hidden:", page.turns - turns);
    document.hidden = false;
    page.happens("visibilitychange");
    // As large as it can be, in the middle, and with as many dots as the screen has there.
    const { canvas } = page;
    const shape = () => console.log(canvas.width, canvas.height, Object.values(canvas.style).join(" "));
    shape();
    [innerWidth, innerHeight] = [400, 800];
    page.happens("resize");
    shape();
    console.log(document.title);
}
key("keydown", { code: "Escape", key: "Escape" });
key("keydown", { code: "KeyB", key: "b" });
page.goes_on(10);
console.log("over:", page.code, page.canvas, page.shown.split("\n").length > 20);
console.log(key("keydown", { code: "KeyB" }), touch("touchstart", [0, 0, 0]), mouse("mousedown", 0, 0), page.happens("contextmenu"));
["blur", "focus", "resize"].forEach((name) => page.happens(name));
"#;

const EVENTS_SEEN: &str = "\
no sound: a page only has windows and their events here, and no sound
no second window: a page has only one window
400 x 200
up before down: true
shift: true
down 225 1073742049 1 1 0 in window 1 after 15000000
A: true
down 4 97 1 1 0 in window 1 after 25000000
held: true
down 4 97 1 1 1 in window 1 after 35000000
up: true,true
up 4 97 0 0 0 in window 1 after 45000000
up 225 1073742049 0 0 0 in window 1 after 45000000
umlaut: true,true
down 47 252 0 1 0 in window 1 after 55000000
up 47 252 0 0 0 in window 1 after 55000000
shift 1: true,true
down 30 49 1 1 0 in window 1 after 65000000
up 30 49 1 0 0 in window 1 after 65000000
numbers: true,true
down 89 1073741913 0 1 0 in window 1 after 75000000
up 89 1073741913 0 0 0 in window 1 after 75000000
enter: true,true
down 40 13 0 1 0 in window 1 after 85000000
up 40 13 0 0 0 in window 1 after 85000000
F5: false,false
down 62 1073741886 0 1 0 in window 1 after 95000000
up 62 1073741886 0 0 0 in window 1 after 95000000
ctrl W: false,false
down 26 119 64 1 0 in window 1 after 105000000
up 26 119 64 0 0 in window 1 after 105000000
unknown: false,false
remote control 13: true,true
down 40 13 0 1 0 in window 1 after 125000000
up 40 13 0 0 0 in window 1 after 125000000
remote control 37: true,true
down 80 1073741904 0 1 0 in window 1 after 135000000
up 80 1073741904 0 0 0 in window 1 after 135000000
remote control 38: true,true
down 82 1073741906 0 1 0 in window 1 after 145000000
up 82 1073741906 0 0 0 in window 1 after 145000000
remote control 39: true,true
down 79 1073741903 0 1 0 in window 1 after 155000000
up 79 1073741903 0 0 0 in window 1 after 155000000
remote control 40: true,true
down 81 1073741905 0 1 0 in window 1 after 165000000
up 81 1073741905 0 0 0 in window 1 after 165000000
remote control 10009: true,true
down 282 1073742106 0 1 0 in window 1 after 175000000
up 282 1073742106 0 0 0 in window 1 after 175000000
remote control 461: true,true
down 282 1073742106 0 1 0 in window 1 after 185000000
up 282 1073742106 0 0 0 in window 1 after 185000000
over the window: true
mouse 0 at 200.0 100.0 by 0.0 0.0, buttons 0
    in the picture: mouse 0 at 50.0 25.0 by 0.0 0.0, buttons 0
two buttons: true
mouse 0 at 204.0 98.0 by 4.0 -2.0, buttons 5
    in the picture: mouse 0 at 51.0 24.5 by 1.0 -0.5, buttons 5
right: true,true
pressed 3 1 2 of mouse 0 at 204.0 98.0
    in the picture: pressed 3 1 2 of mouse 0 at 51.0 24.5
let go 3 0 1 of mouse 0 at 204.0 98.0
    in the picture: let go 3 0 1 of mouse 0 at 51.0 24.5
menu: true
across: true,true,true
pressed 1 1 1 of mouse 0 at 0.0 0.0
mouse 0 at 400.0 200.0 by 400.0 200.0, buttons 1
    in the picture: mouse 0 at 100.0 50.0 by 100.0 50.0, buttons 1
let go 1 0 1 of mouse 0 at 400.0 200.0
    in the picture: let go 1 0 1 of mouse 0 at 100.0 50.0
a finger: true
touches 1 of 1 at 0.25 0.25 by 0.0 0.0, pressure 1.0
    in the picture: touches 1 of 1 at 25.0 12.5 by 0.0 0.0, pressure 1.0
mouse 4294967295 at 100.0 50.0 by -300.0 -150.0, buttons 0
    in the picture: mouse 4294967295 at 25.0 12.5 by -75.0 -37.5, buttons 0
pressed 1 1 1 of mouse 4294967295 at 100.0 50.0
    in the picture: pressed 1 1 1 of mouse 4294967295 at 25.0 12.5
a second one: true
touches 2 of 1 at 0.75 0.75 by 0.0 0.0, pressure 0.5
    in the picture: touches 2 of 1 at 75.0 37.5 by 0.0 0.0, pressure 0.5
both: true
moves 1 of 1 at 0.26 0.25 by 0.01 0.0, pressure 1.0
    in the picture: moves 1 of 1 at 26.0 12.5 by 1.0 0.0, pressure 1.0
mouse 4294967295 at 104.0 50.0 by 4.0 0.0, buttons 1
    in the picture: mouse 4294967295 at 26.0 12.5 by 1.0 0.0, buttons 1
moves 2 of 1 at 0.75 0.77 by 0.0 0.02, pressure 0.75
    in the picture: moves 2 of 1 at 75.0 38.5 by 0.0 1.0, pressure 0.75
the first one: true
left 1 of 1 at 0.26 0.25 by 0.0 0.0, pressure 0.0
    in the picture: left 1 of 1 at 26.0 12.5 by 0.0 0.0, pressure 0.0
mouse 4294967295 at 104.0 50.0 by 0.0 0.0, buttons 0
    in the picture: mouse 4294967295 at 26.0 12.5 by 0.0 0.0, buttons 0
let go 1 0 1 of mouse 4294967295 at 104.0 50.0
    in the picture: let go 1 0 1 of mouse 4294967295 at 26.0 12.5
nobody: true
canceled 2 of 1 at 0.75 0.77 by 0.0 0.0, pressure 1.0
    in the picture: canceled 2 of 1 at 75.0 38.5 by 0.0 0.0, pressure 1.0
another window: true,false
down 80 1073741904 0 1 0 in window 1 after 295000000
up 80 1073741904 0 0 0 in window 1 after 295000000
no focus
back: false
focus
hidden: 0
down 44 32 0 1 0 in window 1 after 1315000000
1600 800 absolute 800px 400px 0px 100px
800 400 absolute 400px 200px 0px 300px
Events
the end after 2325
over: 5 undefined true
false false false false
";

/// The same with two hints: a finger is no mouse, and the mouse is a finger.
const FEWER_SEEN: &str = "\
no sound: a page only has windows and their events here, and no sound
no second window: a page has only one window
400 x 200
across: true,true,true
pressed 1 1 1 of mouse 0 at 0.0 0.0
touches 1 of 18446744073709551615 at 0.0 0.0 by 0.0 0.0, pressure 1.0
mouse 0 at 400.0 200.0 by 400.0 200.0, buttons 1
    in the picture: mouse 0 at 100.0 50.0 by 100.0 50.0, buttons 1
moves 1 of 18446744073709551615 at 1.0 1.0 by 1.0 1.0, pressure 1.0
    in the picture: moves 1 of 18446744073709551615 at 100.0 50.0 by 100.0 50.0, pressure 1.0
let go 1 0 1 of mouse 0 at 400.0 200.0
    in the picture: let go 1 0 1 of mouse 0 at 100.0 50.0
left 1 of 18446744073709551615 at 1.0 1.0 by 0.0 0.0, pressure 0.0
    in the picture: left 1 of 18446744073709551615 at 100.0 50.0 by 0.0 0.0, pressure 0.0
a finger: true
touches 1 of 1 at 0.25 0.25 by 0.0 0.0, pressure 1.0
    in the picture: touches 1 of 1 at 25.0 12.5 by 0.0 0.0, pressure 1.0
a second one: true
touches 2 of 1 at 0.75 0.75 by 0.0 0.0, pressure 0.5
    in the picture: touches 2 of 1 at 75.0 37.5 by 0.0 0.0, pressure 0.5
both: true
moves 1 of 1 at 0.26 0.25 by 0.01 0.0, pressure 1.0
    in the picture: moves 1 of 1 at 26.0 12.5 by 1.0 0.0, pressure 1.0
moves 2 of 1 at 0.75 0.77 by 0.0 0.02, pressure 0.75
    in the picture: moves 2 of 1 at 75.0 38.5 by 0.0 1.0, pressure 0.75
the first one: true
left 1 of 1 at 0.26 0.25 by 0.0 0.0, pressure 0.0
    in the picture: left 1 of 1 at 26.0 12.5 by 0.0 0.0, pressure 0.0
nobody: true
canceled 2 of 1 at 0.75 0.77 by 0.0 0.0, pressure 1.0
    in the picture: canceled 2 of 1 at 75.0 38.5 by 0.0 0.0, pressure 1.0
the end after 70
over: 5 undefined true
false false false false
";

#[test]
fn every_event_in_a_page() {
    if !systems::is_web() {
        return;
    }
    let dir = build_ours("events");
    let settings = "jumps: true, screen: [800, 600, 2]";
    let events = |settings: &str, is_short: bool| {
        let script = format!("const is_short = {is_short};\n{EVENTS}");
        play(&dir, settings, &script)
    };
    assert_eq!(events(settings, false), EVENTS_SEEN);
    let hints = "args: ['SDL_TOUCH_MOUSE_EVENTS=0', 'SDL_MOUSE_TOUCH_EVENTS=1']";
    assert_eq!(events(&format!("{settings}, {hints}"), true), FEWER_SEEN);
}

/// SDL 3 on this computer has made the picture with this digest.
const LETTERS: &str = "93f952f30e06adc1eb48d549a896afbabad2b1bffb6430528b0c54f2a9576fb2";

#[test]
fn a_page_draws_what_sdl_draws() {
    if !systems::is_web() {
        return;
    }
    let dir = build_ours("letters");
    // The page offers its file as a download, without the folder.
    let script = "console.log(page.code, page.canvas, page.shown);";
    let settings = "args: ['some/ours.bmp'], downloads: '.'";
    assert_eq!(play(&dir, settings, script), "0 undefined \n");
    let ours = std::fs::read(dir.join("ours.bmp")).unwrap();
    let digest = digest::digest(&digest::SHA256, &ours);
    let digest: String = digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest, LETTERS);
    let source = systems_folder().join("letters.cns");
    let source = source.to_str().unwrap();
    let output = cns_in(&dir, &["run", "--native", source, "--", "theirs.bmp"]);
    if text(&output.stderr).contains("there is no library `SDL3`") {
        println!("not compared, as SDL 3 is not on this computer");
        return;
    }
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(std::fs::read(dir.join("theirs.bmp")).unwrap() == ours);
}

/// The colors in `examples/blocks/src/draw.cns`, and what the game prints for them. `play` in the game's page finds them there.
const BOARD: &str = r#"
const NAMES = {
    "36,39,54": ".", "62,67,90": "+", "69,196,220": "1", "82,120,230": "2", "236,148,60": "3", "236,206,72": "4", "104,200,98": "5",
    "170,104,224": "6", "226,86,92": "7",
};
// 20 rows of 10 cells, from what is on the canvas. Those that are empty are left out.
const board = (what) => {
    const { canvas } = page, scale = canvas.width / 490;
    const cell = (x, y) => {
        const at = 4 * (Math.floor((20 + y * 28 + 14) * scale) * canvas.width + Math.floor((20 + x * 28 + 14) * scale));
        return NAMES[canvas.data.slice(at, at + 3).join()];
    };
    const rows = Array.from({ length: 20 }, (_, y) => Array.from({ length: 10 }, (_, x) => cell(x, y)).join(""));
    console.log([what, ...rows.filter((row) => row !== "..........")].join("\n"));
};
const touch = (kind, x, y, identifier = 0) => {
    const box = page.canvas.getBoundingClientRect();
    const place = { identifier, clientX: box.left + x / 490 * box.width, clientY: box.top + y / 600 * box.height };
    if (!page.happens(kind, { changedTouches: [place] })) console.log("the browser gets this too");
    page.goes_on(20);
};
const key = (code, keyCode) => {
    ["keydown", "keyup"].forEach((name) => page.happens(name, { key: "", code, keyCode }));
    page.goes_on(20);
};
"#;

/// `examples/blocks` as a page. Its files are also those of an app for TVs.
#[test]
fn a_game_in_a_page() {
    if !systems::is_web() {
        return;
    }
    let dir = common::folder("page_game", &[]);
    std::fs::create_dir_all(&dir).unwrap();
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/blocks");
    let page = dir.join("page");
    let output = cns_in(
        &example,
        &["build", "--native", "-o", page.to_str().unwrap()],
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let files = [
        "index.html",
        "config.xml",
        "appinfo.json",
        "icon.png",
        "icon-80.png",
        "icon-130.png",
    ];
    let wrote = files.map(|name| format!("wrote {}\n", page.join(name).display()));
    assert_eq!(text(&output.stdout), wrote.concat());

    // It draws what it prints, and the same as with the real SDL. An app only prints for the console.
    let out = dir.join("pictures");
    std::fs::create_dir_all(&out).unwrap();
    let settings = "args: ['pictures', 'pictures'], downloads: 'pictures', is_quiet: true";
    let script = "process.stdout.write(page.printed.join('\\n') + '\\n');\n\
                  process.exitCode = page.code || page.shown.length;";
    let printed = play(&dir, settings, script);
    pictures::check(&printed, &out);
    std::fs::create_dir(dir.join("sdl")).unwrap();
    let folder = dir.join("sdl");
    let args = [
        "run",
        "--native",
        "--",
        "pictures",
        folder.to_str().unwrap(),
    ];
    let output = cns_in(&example, &args);
    if text(&output.stderr).contains("there is no library `SDL3`") {
        println!("not compared, as SDL 3 is not on this computer");
    } else {
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), printed);
        for number in 1..=4 {
            let name = format!("{number}.bmp");
            let read = |folder: &Path| std::fs::read(folder.join(&name)).unwrap();
            assert!(read(&out) == read(&folder), "{name}");
        }
    }

    // The clock starts at the same time each time, so the same pieces come.
    let script = r#"
page.goes_on(100);
board(document.title);
touch("touchstart", 200, 300);
touch("touchend", 205, 295);
board("a tap turns it");
touch("touchstart", 200, 300);
touch("touchmove", 280, 310);
touch("touchend", 280, 310);
board("two to the right");
touch("touchstart", 200, 300);
touch("touchmove", 200, 400);
touch("touchend", 200, 400);
board("a swipe drops it");
key("", 37);
key("", 38);
board("a remote control");
key("", 13);
board("ok");
for (let i = 0; i < 30; i++) key("Space", 32);
board("the end");
key("Space", 32);
page.goes_on(1500);
touch("touchstart", 200, 300);
touch("touchend", 200, 300);
board("a new one");
key("", 461);
console.log(page.code, page.canvas, page.button.textContent, JSON.stringify(page.shown), page.left);
page.button.onclick();
console.log(page.left);
"#;
    let settings = "jumps: true, screen: [400, 800, 2]";
    let wanted = "\
Blocks
...1111...
...++++...
a tap turns it
.....1....
.....1....
.....1....
.....+....
.....+....
.....+....
.....+....
two to the right
.......1..
.......1..
.......1..
.......+..
.......+..
.......+..
.......+..
a swipe drops it
....3.....
....33....
.......1..
....+..1..
....+..1..
....++.1..
a remote control
..333.....
..3.......
.......1..
.......1..
..+++..1..
..+....1..
ok
...44.....
...++..1..
...++..1..
..333..1..
..3....1..
the end
...1111...
...44.....
...44.....
....3.....
....3.....
....33....
...666....
....6.....
...77.....
....77....
....2.....
....2.....
...22.....
....55....
...55.....
...44..1..
...44..1..
..333..1..
..3....1..
a new one
...1111...
...++++...
0 points
0 undefined Start again \"\" undefined
again
";
    let script = format!("{BOARD}{script}");
    assert_eq!(play(&dir, settings, &script), wanted);
}

/// An app that ends in different ways: a TV closes it, unless there is something to read. Elsewhere, there is a button.
#[test]
fn how_an_app_in_a_page_ends() {
    if !systems::is_web() {
        return;
    }
    let toml = "[package]\nname = \"little\"\nversion = \"1.2.3\"\n\n\
                [app]\ntitle = \"A little <app>\"\nid = \"org.example.little\"\nicon = \"art/icon.png\"\n";
    let main = r#"
fn main() -> Result<Int, String> {
    print("for the console")
    sleep(Duration.milliseconds(5))
    match Env.args()[0] {
        "well" => return Ok(0)
        "three" => return Ok(3)
        "fails" => return Err("no luck")
        _ => {
            let none: List<Int> = []
            return Ok(none[0])
        }
    }
}
"#;
    let dir = common::folder(
        "page_ends",
        &[("common.toml", toml), ("src/main.cns", main)],
    );
    std::fs::create_dir(dir.join("art")).unwrap();
    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/blocks/icon.png");
    std::fs::copy(&icon, dir.join("art/icon.png")).unwrap();
    let output = cns_in(&dir, &["build", "--native", "-o", "page"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));

    let file = |name: &str| std::fs::read(dir.join("page.real").join(name)).unwrap();
    assert!(file("icon.png") == std::fs::read(&icon).unwrap());
    let page = text(&file("index.html"));
    assert!(page.contains("<title>A little &lt;app&gt;</title>"));
    let samsung = text(&file("config.xml"));
    assert!(samsung.contains(" version=\"1.2.3\" "), "{samsung}");
    assert!(samsung.contains("<name>A little &lt;app&gt;</name>"));
    let lg: serde_json::Value = serde_json::from_slice(&file("appinfo.json")).unwrap();
    assert_eq!(lg["title"], "A little <app>");
    for (name, width) in [("icon", 80), ("largeIcon", 130)] {
        let icon = file(lg[name].as_str().unwrap());
        // The size of a PNG file is always in the same place.
        assert_eq!(
            (&icon[1..4], &icon[16..24]),
            (&b"PNG"[..], &[0, 0, 0, width, 0, 0, 0, width][..])
        );
    }

    let script = r#"
page.goes_on(100);
console.info([page.code, page.left, page.button?.textContent, JSON.stringify(page.shown.split("\n  in ")[0]), page.printed[0]].join(" | "));
if (page.button) {
    page.happens("keydown", { keyCode: 65 });
    console.info(page.left);
    page.happens("keydown", { keyCode: 10009 });
    console.info(page.left);
    page.left = undefined;
    page.button.onclick();
    console.info(page.left);
}
"#;
    let ends = |how: &str, agent: &str| {
        let settings = format!("args: ['{how}'], agent: '{agent}', jumps: true, is_quiet: true");
        play(&dir, &settings, script)
    };
    let samsung = "Mozilla/5.0 (SMART-TV; Linux; Tizen 6.0) AppleWebKit/537.36 (KHTML, like Gecko) 76.0.3809.146/6.0 TV Safari/537.36";
    let lg = "Mozilla/5.0 (Web0S; Linux/SmartTV) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/79.0.3945.79 Safari/537.36";
    for agent in [samsung, lg] {
        assert_eq!(
            ends("well", agent),
            "0 | closed |  | \"\" | for the console\n"
        );
        for (how, code, shown) in [
            ("three", 3, ""),
            ("fails", 1, "wrong error: no luck\\n"),
            (
                "stops",
                3,
                "wrong [R0008] Stopped: no element 0 in an empty List",
            ),
        ] {
            let wanted = format!(
                "{code} |  | Close | \"{shown}\" | for the console\nundefined\nclosed\nclosed\n"
            );
            assert_eq!(ends(how, agent), wanted);
        }
    }
    let wanted = "0 |  | Start again | \"\" | for the console\nundefined\nundefined\nagain\n";
    assert_eq!(ends("well", "Mozilla/5.0 (Android 14; Mobile)"), wanted);
}
