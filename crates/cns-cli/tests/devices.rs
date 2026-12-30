//! Interrupts and ports in the VM, where a task of the program is the device. `bare.rs` has those of a real computer.

#[allow(dead_code)]
mod common;

use common::{cns, folder};

/// What a program shows, with its exit code and errors at the end, without a seed and with several.
fn run(name: &str, source: &str, seeds: u64) -> Vec<String> {
    let dir = folder(name, &[("main.cns", source)]);
    let one = |args: &[&str]| {
        let (code, out, err) = cns(&dir, &[&["run"], args, &["main.cns"]].concat());
        format!("{out}{err}{code}")
    };
    let mut all = vec![one(&["--now", "2026-12-30T09:30:00Z"])];
    all.extend((1..=seeds).map(|seed| one(&["--seed", &seed.to_string()])));
    all
}

/// The same for one that always does the same.
fn always(name: &str, source: &str, wanted: &str) {
    for (seed, out) in run(name, source, 40).iter().enumerate() {
        assert_eq!(out, wanted, "{name}, seed {seed}");
    }
}

/// Each of the results has all of these in it.
fn always_has(name: &str, source: &str, wanted: &[&str]) {
    for (seed, out) in run(name, source, 15).iter().enumerate() {
        for wanted in wanted {
            let message = format!("{name}, seed {seed}: {out}\nhas no {wanted}");
            assert!(out.contains(wanted), "{message}");
        }
    }
}

/// A device that keeps what was written to its ports, and sends no interrupts.
const KEEPS: &str = "import std/bare

struct Keeps: bare.Device {
    all: Map<Int, Int>

    fn interrupt(mut self) -> Option<bare.Line> { return None }

    fn read(mut self, port: UInt16) -> Int {
        return match self.all.get(to_int(port)) {
            Some(value) => value
            None => -1
        }
    }

    fn write(mut self, port: UInt16, value: Int) { self.all[to_int(port)] = value }
}

fn device() -> Keeps { return Keeps { all: [:] } }
";

#[test]
fn ports() {
    let source = r#"
fn main() {
    scope {
        spawn bare.simulate(device())
        unsafe {
            print("${bare.read_port(1)} ${bare.read_port16(1)} ${bare.read_port32(1)}")
            bare.write_port32(1, 4275878552)
            print("${bare.read_port(1)} ${bare.read_port16(1)} ${bare.read_port32(1)}")
            bare.write_port(65535, 255)
            bare.write_port16(0, 65535)
            print("${bare.read_port32(65535)} ${bare.read_port32(0)}")
        }
        return
    }
}
"#;
    let wanted = "255 65535 4294967295\n152 47768 4275878552\n255 65535\n0";
    always("ports", &format!("{KEEPS}{source}"), wanted);
}

/// Nobody else has a turn between two ports, unless there is a call or a loop.
#[test]
fn nobody_comes_between() {
    let source = |between: &str| {
        let source = r#"
fn nothing() {}

fn add() {
    for _ in 0..20 {
        unsafe {
            let before = bare.read_port32(7)
            BETWEEN
            bare.write_port32(7, before + 1)
        }
    }
}

fn main() {
    scope {
        spawn bare.simulate(device())
        unsafe { bare.write_port32(7, 0) }
        scope {
            spawn add()
            spawn add()
        }
        print(unsafe { bare.read_port32(7) })
        return
    }
}
"#;
        format!("{KEEPS}{}", source.replace("BETWEEN", between))
    };
    always("between", &source("let more = before * 2"), "40\n0");
    let others = run("between_call", &source("nothing()"), 40);
    assert_eq!(others[0], "40\n0");
    assert!(others.iter().any(|out| out != "40\n0"), "{others:?}");
}

/// Each line has its own driver, and none of the interrupts is for the other one.
#[test]
fn two_lines() {
    let source = r#"import std/bare

struct Both: bare.Device {
    count: Int
    keys: Int
    moves: Int

    fn interrupt(mut self) -> Option<bare.Line> {
        if self.count == 40 { return None }
        self.count += 1
        if self.count % 4 == 0 {
            self.moves += 1
            return Some(bare.Line.Mouse)
        }
        self.keys += 1
        return Some(bare.Line.Other(1))
    }

    fn read(mut self, port: UInt16) -> Int {
        if port == 1 {
            let found = self.keys
            self.keys = 0
            return found
        }
        let found = self.moves
        self.moves = 0
        return found
    }

    fn write(mut self, port: UInt16, value: Int) {}
}

fn driver(line: bare.Line, port: UInt16, found: Channel<Int>, count: Int) {
    var all = 0
    while all < count {
        bare.wait_for(line)
        all += to_int(unsafe { bare.read_port(port) })
    }
    found.send(all)
}

fn main() {
    let keys: Channel<Int> = Channel.new(1)
    let moves: Channel<Int> = Channel.new(1)
    scope {
        spawn bare.simulate(Both { count: 0, keys: 0, moves: 0 })
        spawn driver(bare.Line.Keyboard, 1, keys, 30)
        spawn driver(bare.Line.Mouse, 2, moves, 10)
        match keys.receive() { Some(n) => print("${n} keys"), None => {} }
        match moves.receive() { Some(n) => print("${n} moves"), None => {} }
        return
    }
}
"#;
    always("two_lines", source, "30 keys\n10 moves\n0");
}

/// Two tasks that wait for the same line both get theirs, in the order in which they came.
#[test]
fn two_wait_for_one_line() {
    let source = r#"import std/bare

struct Rings: bare.Device {
    left: Int

    fn interrupt(mut self) -> Option<bare.Line> {
        if self.left == 0 { return None }
        self.left -= 1
        return Some(bare.Line.Serial1)
    }

    fn read(mut self, port: UInt16) -> Int { return self.left }

    // Rings this many times.
    fn write(mut self, port: UInt16, value: Int) { self.left = value }
}

fn wait(name: String, heard: Channel<String>) {
    bare.wait_for(bare.Line.Serial1)
    heard.send(name)
}

fn main() {
    let heard: Channel<String> = Channel.new(1)
    scope {
        spawn bare.simulate(Rings { left: 0 })
        for name in ["a", "b", "c"] {
            spawn wait(name, heard)
            sleep(Duration.milliseconds(1))
        }
        for _ in 0..3 {
            unsafe { bare.write_port(1, 1) }
            match heard.receive() { Some(name) => print(name), None => {} }
        }
        return
    }
}
"#;
    always("same_line", source, "a\nb\nc\n0");
}

/// A driver that asks again and again, without an interrupt. And one that starts late: what came before is not lost.
#[test]
fn asking_and_coming_late() {
    let source = r#"import std/bare

struct Slow: bare.Device {
    moments: Int

    fn interrupt(mut self) -> Option<bare.Line> {
        self.moments += 1
        return if self.moments == 5 { Some(bare.Line.Serial2) } else { None }
    }

    fn read(mut self, port: UInt16) -> Int { return self.moments }

    fn write(mut self, port: UInt16, value: Int) {}
}

fn main() {
    scope {
        spawn bare.simulate(Slow { moments: 0 })
        while unsafe { bare.read_port(1) } < 9 {}
        print("asked")
        bare.wait_for(bare.Line.Serial2)
        print("late")
        sleep(Duration.days(1000))
        print("and later")
        let before = unsafe { bare.read_port32(1) }
        sleep(Duration.milliseconds(100))
        print(unsafe { bare.read_port32(1) } > before)
        return
    }
}
"#;
    always("late", source, "asked\nlate\nand later\ntrue\n0");
}

/// A task that waits can be stopped, also if it is the device. Whoever comes after it goes on.
#[test]
fn stopped_while_waiting() {
    let source = r#"import std/bare

struct Once: bare.Device {
    name: Int
    sent: Bool

    fn interrupt(mut self) -> Option<bare.Line> {
        if self.sent { return None }
        self.sent = true
        return Some(bare.Line.Keyboard)
    }

    fn read(mut self, port: UInt16) -> Int {
        // Others can have a turn in the middle of this.
        sleep(Duration.milliseconds(5))
        return self.name
    }

    fn write(mut self, port: UInt16, value: Int) {}
}

fn wait(done: Channel<Int>) {
    bare.wait_for(bare.Line.Keyboard)
    done.send(1)
}

fn ask(done: Channel<Int>) { done.send(to_int(unsafe { bare.read_port(3) })) }

fn received(from: Channel<Int>) -> Int {
    return match from.receive() {
        Some(n) => n
        None => -1
    }
}

fn main() {
    let done: Channel<Int> = Channel.new(1)
    scope {
        let first = spawn wait(done)
        spawn wait(done)
        sleep(Duration.milliseconds(1))
        first.cancel()
        spawn bare.simulate(Once { name: 1, sent: false })
        print("interrupted ${received(done)}")
        let asks = spawn ask(done)
        sleep(Duration.milliseconds(2))
        asks.cancel()
        spawn ask(done)
        print("answered ${received(done)}")
        // the end
        return
    }
}
"#;
    always("stopped", source, "interrupted 1\nanswered 1\n0");

    let source = source.replace("spawn bare.simulate(", "let old = spawn bare.simulate(");
    // The first device is gone before it has answered, and the second one does it.
    let source = source.replace(
        "        // the end\n",
        "        spawn ask(done)\n        sleep(Duration.milliseconds(2))\n        old.cancel()\n        \
         sleep(Duration.milliseconds(1))\n        spawn bare.simulate(Once { name: 2, sent: false })\n        \
         print(\"answered ${received(done)}\")\n",
    );
    let wanted = "interrupted 1\nanswered 1\nanswered 2\n0";
    always("changed", &source, wanted);
}

#[test]
fn stopping_everything() {
    let source = r#"
fn end() { bare.halt() }

fn main() {
    scope {
        spawn bare.simulate(device())
        print("first")
        end()
        print("never")
    }
}
"#;
    always("halt", &format!("{KEEPS}{source}"), "first\n0");

    let source = r#"import std/bare
import other

fn show(text: String) { bare.to_serial("[${text}]") }

fn main() {
    print("a")
    bare.print_with(show)
    print(1)
    other.say(2.5)
    bare.print_with(twice)
    print("b")
}

fn twice(text: String) { bare.to_serial("${text} ${text}") }
"#;
    let other = "pub fn say(n: Float) { print(\"it is ${n}\") }\n";
    let dir = folder("shown", &[("main.cns", source), ("other.cns", other)]);
    let (code, out, err) = cns(&dir, &["run", "main.cns"]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(out, "a\n[1]\n[it is 2.5]\nb b\n");
}

#[test]
fn what_stops_the_program() {
    let waits = "import std/bare\n\nfn main() { bare.wait_for(bare.Line.Keyboard) }\n";
    let none =
        "In the VM, the program itself has to be the device, see `simulate` in `std/bare`\n3";
    let stuck = "[R0017] Stopped: every task is waiting, and nothing can wake one\n";
    let in_main = "  in main (main.cns:3:13)\n";
    always("no_device", waits, &format!("{stuck}{in_main}{none}"));
    let reads = "import std/bare\n\nfn main() { print(unsafe { bare.read_port(1) }) }\n";
    let in_main = "  in main (main.cns:3:28)\n";
    always("no_port", reads, &format!("{stuck}{in_main}{none}"));

    let quiet = "
fn main() {
    scope {
        spawn bare.simulate(device())
        bare.wait_for(bare.Line.Keyboard)
    }
}
";
    let wanted = [
        "[R0017]",
        "  in main (main.cns:23:9)\nAlso waiting:\n  in a task from main (main.cns:22:9)\n",
        "The simulated device had 1000 moments to send an interrupt, and there was none\n3",
    ];
    always_has("quiet", &format!("{KEEPS}{quiet}"), &wanted);

    let second = quiet.replace(
        "bare.wait_for(bare.Line.Keyboard)",
        "spawn bare.simulate(device())",
    );
    let wanted = ["[R0039] Stopped: another task simulates the device already\n"];
    always_has("second", &format!("{KEEPS}{second}"), &wanted);

    for (line, shown) in [
        ("0", "0"),
        ("2", "2"),
        ("16", "16"),
        ("-1", "-1"),
        ("1 << 40", "1099511627776"),
    ] {
        let source = waits.replace("Keyboard", &format!("Other({line})"));
        let wanted = format!(
            "[R0038] Stopped: no interrupt comes from the line {shown}, only from 1 to 15 without 2\n  \
             in main (main.cns:3:13)\n3"
        );
        always("line", &source, &wanted);
    }
}

#[test]
fn what_the_compiler_says() {
    let dir = folder(
        "compiler",
        &[(
            "main.cns",
            "import std/bare\n\nfn main() { bare.write_port(1, 2) }\n",
        )],
    );
    let (code, _, err) = cns(&dir, &["check", "main.cns"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("[E0367] Error: nobody can check what `write_port` does to the computer"),
        "{err}"
    );

    // A native program with a system cannot do any of this, and no native one can simulate a device.
    let source = "
fn main() {
    scope {
        spawn bare.simulate(device())
        drive()
        return
    }
}

fn drive() { print(unsafe { bare.read_port(1) }) }
";
    let source = format!("{KEEPS}{source}");
    let system = "[package]\nname = \"a\"\n";
    let none = "[package]\nname = \"a\"\nsystem = \"none\"\n";
    let dir = folder(
        "both",
        &[("common.toml", system), ("src/main.cns", &source)],
    );
    let bare = folder("bare", &[("common.toml", none), ("src/main.cns", &source)]);
    let processor = "[E0604] Error: a program for a system cannot use ports, interrupts or `halt`";
    let device = "[E0604] Error: a native program cannot simulate a device";
    for (dir, has_system) in [(&dir, true), (&bare, false)] {
        assert_eq!(cns(dir, &["check"]).0, 0);
        assert_eq!(cns(dir, &["run"]).1, "255\n");
        for args in [&["run", "--native"][..], &["build", "--native"]] {
            let (code, _, err) = cns(dir, args);
            assert_eq!(code, 1);
            assert!(err.contains(device), "{err}");
            assert!(
                err.contains("`main > bare.simulate`; only `cns run`"),
                "{err}"
            );
            assert_eq!(err.contains(processor), has_system, "{err}");
            let way = "`main > drive > bare.read_port`; `cns run` and `cns test` can";
            assert_eq!(err.contains(way), has_system, "{err}");
        }
    }

    // What shows the text needs no computer, so it also works with a system.
    let shown = "import std/bare\n\nfn main() {\n    bare.print_with(show)\n    print(1)\n    let all = [1]\n    \
                 print(all[2])\n}\n\nfn show(text: String) { bare.to_serial(\"[${text}]\") }\n";
    std::fs::write(dir.join("src/main.cns"), shown).unwrap();
    let (code, out, err) = cns(&dir, &["run", "--native"]);
    let report =
        "[R0008] Stopped: no element 2, as the only one is 0\n  in main (src/main.cns:7:11)\n";
    assert_eq!((code, err.as_str()), (3, report));
    let report: Vec<String> = report.lines().map(|line| format!("[{line}]\n")).collect();
    assert_eq!(out, format!("[1]\n{}", report.concat()));
}

/// A package that uses a port can do anything, and has to be allowed to.
#[test]
fn a_package_needs_to_be_allowed() {
    let program = "[package]\nname = \"a\"\n\n[dependencies]\nclock = { path = \"clock\" }\n";
    let package = "[package]\nname = \"clock\"\n";
    let clock = "import std/bare\n\npub fn seconds() -> Int { return to_int(unsafe { bare.read_port(0x71) }) }\n";
    let main = "import clock\n\nfn main() { print(clock.seconds()) }\n";
    let dir = folder(
        "package",
        &[
            ("common.toml", program),
            ("src/main.cns", main),
            ("clock/common.toml", package),
            ("clock/src/lib.cns", clock),
        ],
    );
    let (code, _, err) = cns(&dir, &["check"]);
    assert_eq!(code, 1, "{err}");
    assert!(
        err.contains("[E0602]") && err.contains("`bare.read_port`"),
        "{err}"
    );
    let allowed = program.replace("\"clock\" }", "\"clock\", allow = [\"raw\"] }");
    std::fs::write(dir.join("common.toml"), allowed).unwrap();
    assert_eq!(cns(&dir, &["check"]).0, 0);
}
