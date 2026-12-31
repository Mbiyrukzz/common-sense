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

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

use native::{Outcome, cns, outcome, systems, text};

/// Builds a page out of a program in a folder, and gives what `cns` says.
fn build(dir: &Path, program: &str) -> Output {
    let (source, out) = (dir.join(program), dir.join(program).with_extension("page"));
    let (source, out) = (source.to_str().unwrap(), out.to_str().unwrap());
    cns(&["build", "--native", "-o", out, source])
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
    command.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/systems/page.mjs"));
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
