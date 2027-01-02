# cns-lang

cns-lang, the Common Sense language, is for software that has to work. Its tests run a program in many orders, and with answers
that get lost. So they find mistakes that hardly ever show while programming, and can repeat each of them.

It is statically typed. A program starts at once in a virtual machine, or becomes a native program that is a single file. Today, this is
for services and small games on Linux. Apps and operating systems are the goal.

This is a preview, so anything can still change. The [roadmap](docs/roadmap.md) says what is there, and what comes next.

```
fn fibonacci(n: Int) -> Int {
    if n <= 1 {
        return n
    }

    return fibonacci(n - 1) + fibonacci(n - 2)
}

fn main() {
    print("fibonacci(20) = ${fibonacci(20)}")
}
```

The [tutorial](docs/tutorial.md) builds a service with a database and tests from nothing.

## Use

```
cargo build --release
./target/release/cns run examples/fibonacci.cns
```

| Command | Does |
|---|---|
| `cns new <folder>` | Makes a project. With `--godot`, it is a game for [Godot](docs/language.md#games-with-godot) |
| `cns run [file] [-- args]` | Runs a `.cns` source or `.csbc` bytecode file. What comes after `--` is for the program |
| `cns test [file] [name]` | Runs the [tests](docs/language.md#tests), each one with many orders of its tasks |
| `cns check [file]` | Reports errors without running. With `--database <url>`, also in queries for PostgreSQL and MySQL |
| `cns fmt [file]` | Writes the code in [the usual form](docs/language.md#formatting) |
| `cns build [file] [-o out]` | Compiles to bytecode |
| `cns build --native [file] [-o out]` | Makes a program that needs no `cns`, is [much faster](docs/language.md#native-programs) and runs its tasks on [all cores](docs/language.md#several-cores) |
| `cns build --native --for linux-arm64 [file]` | Makes it for [another system](docs/language.md#for-other-systems), such as `windows-x86_64`, and for every Linux since 2018 |
| `cns build --native --for web [file]` | Makes a page that runs it [in a browser](docs/language.md#in-a-browser) |
| `cns run --native [file] [-- args]` | Makes such a program in less time, and starts it. Only these can [call C](docs/language.md#calls-to-c) |
| `cns disasm [file]` | Shows the bytecode |
| `cns lsp` | Tells an editor about mistakes while typing; the editor starts it |
| `cns effects [file]` | Shows which packages use files, the network, databases, environment variables, arguments, C or Godot, how, and whether they may |

`cns help` lists the options of `run`, such as limits. `--seeds 1000` runs a program with tasks in many
orders to find mistakes, and `--seed` repeats one of these runs exactly. With `--faults`, some requests
and some calls to databases fail, get lost or come late. `cns test` does all this for each test. There, services and
those who send them requests are in the same program, as in `examples/stock/src/shop_test.cns`. `examples/library.cns`
uses a database.

Without a file, these work on the project in the current folder: the one with a
`common.toml`, which starts at `src/main.cns`. `examples/stock` is one, with a service that answers
requests and keeps its data in a database. `examples/shop` uses the packages in `examples/money` and
`examples/receipts`, and allows the second one to use files.

`examples/blocks` is a game in a window. It needs a C compiler and SDL 3, and starts with `cns run --native` in its folder. Its rules are tested
without both. With `cns build --native --for web`, it is a page that one can also play on a phone, and with `--for android-arm64` an app. `examples/tiny` is a small kernel, which starts the computer itself. `cns run --native` opens it in QEMU, and it answers
the keyboard while two programs take turns.

Three of the projects in `examples` have more than 500 lines: `site` makes a website out of Markdown
files, `caves` is a game that you can play or watch, and `rooms` is a service that books rooms. All have tests, and the first
lines of `src/main.cns` say how to start them. `examples/signup` is the service from the tutorial.

Exit codes: 0 success, 1 the code has errors, 2 `cns` was misused or could not
read a file, 3 the program was stopped while running. With `cns run`, a program can also
[choose its own](docs/language.md#programs).

For VS Code, there is an [extension](editors/vscode/README.md) with colours, mistakes while typing, formatting and a click to run a test.

## Layout

| Crate | Job |
|---|---|
| `cns-syntax` | Lexer, parser, syntax tree, finding modules, diagnostics |
| `cns-sema` | Names and types |
| `cns-ir` | Control-flow graph (MIR), ownership check, and from there to bytecode or to C |
| `cns-bytecode` | Bytecode format, verifier, disassembler |
| `cns-vm` | Interpreter; depends only on `cns-bytecode` |
| `cns-godot` | The classes of Godot with their functions, as a list |
| `cns-runtime` | What native programs need besides the C that is made from them |
| `cns-windows` | The few functions that only Windows has |
| `cns-library` | Builds `cns-runtime` as a library, for `cns` itself and for other systems |
| `cns-cli` | The `cns` command |

Only `cns-runtime` and `cns-windows` contain `unsafe` code, as Rust and C cannot call each other without it. The workspace
forbids it everywhere else. Building needs a C compiler, for the library that `https` uses, for SQLite, and to
put `cns-runtime` into `cns`.

## Test

`cargo test` runs everything. The programs in `tests/conformance` define how the
language behaves, with expected results written as comments. Add one with every
feature. Other tests damage source and bytecode at random and check that nothing
crashes, and run random programs with tasks in many orders to check that the results stay the same and
that channels lose nothing. Files in simulated runs are compared with real ones,
and the effects that the compiler finds with what the finished code calls. Arguments, input and exit codes are the same for a program that `cns` runs and for a native one. In random projects,
packages use files, the network and databases only where `common.toml` allows it. Random services
answer the same in every order, and leave nothing behind when they fail, are too slow or are stopped.
A real server gives the same answers as a simulated one to requests that arrive in any pieces, and
survives broken ones. When a connection breaks, after any byte, a program that has sent a request
knows whether the other side can have seen it. This is also tested with TLS, false certificates, and the
server of Python, if there is one. With `--faults`, programs that pay twice are found, and those that do it right pass, with
requests as well as with databases. Values of random types go into JSON and back, and if one place in the JSON is broken, the
message names exactly this place. Random queries give what the SQLite of Python gives for them, if there is one. Of random queries with mistakes, the
compiler rejects those that fail when they run, and marks the word that is wrong. With random tables, whatever it says about `null` and types
goes wrong for some random rows. Random functions put queries together and run with many arguments, and the compiler knew each query that comes out. A database that
others change at the same time, or that was left by a crash, is copied for a simulated run as it was at one moment, and stays as
it is.
What random transactions in many tasks see and do is the same as if one ran after the other, even if some fail or are stopped anywhere.
Queries and transactions do the same in real runs. A program that changes a database is killed again and again, and what it was told is
always there. With a stand-in for the disk, this also holds if the power fails.
Another test follows the tutorial step by step, and compares what each command prints with what stands there.
Native programs do the same as the VM, also random ones, and watch their own memory while they are tested. On one core, their tasks take turns
in the same order. On several, `native_threads` runs random programs that have only one right result, with GCC watching whether two threads use the same place without a lock. Tasks leave nothing behind, wherever they are stopped. `CNS_PROGRAMS=1000 cargo test --test native random` tries
more programs, with `native_tasks` more of those with tasks, and with `native_outside` more with requests and databases. An error in a
request frees all that the request had, also if memory runs out anywhere in it. All tests of the real server, the client and real databases
run a second time with native programs. `tests/arm/run.sh` does all of this for ARM, in an emulator. `tests/systems/run.sh` makes
programs with `--for`, and runs them on a Linux from 2018, with the C library of Android, in [Wine](https://www.winehq.org), and as pages in Node. The programs in `tests/speed` are for measuring.

`tests/godot/run.sh` starts games in the real [Godot](https://godotengine.org), without a window, and loads it first if it is not there (67 MB).
What each game prints is compared with a file next to it, with errors in all places where a script can have one. The memory is watched too,
and the editor gets new versions of a library while it is open. Without Godot, `cargo test` leaves these tests out.

`tests/postgres/run.sh` starts a server with PostgreSQL and runs the tests that need one, and `tests/mysql/run.sh` does this with MySQL.
Without them, `cargo test` leaves these tests out. Both also run the tests of simulated runs with a server: random programs give
the same twice for each seed, also with `--faults` and on a busy computer, and nothing is left behind there.
Random programs do the same there as with SQLite. The compiler asks the server about random queries, and each one that it rejects also fails when it runs.
When a connection breaks, after any byte in either direction, the program knows what
has happened. False servers on another computer learn nothing, as the connection has to be secure. On this computer, one with
PostgreSQL does not get the password either. With MySQL it could, see the [language reference](docs/language.md#mysql). If a program
ends in the middle of changing the tables in MySQL, the next one notices.

The extension for VS Code has two tests in `editors/vscode`, after `npm ci`: `npm test` compares its colours with what the compiler takes each word for,
and `node test/vscode/run.js ../../target/debug/cns` lets a real VS Code find and lose mistakes, format and run a test.

GitHub runs all of this for each push, as `.github/workflows/tests.yml` says: on Linux with processors by Intel or AMD and by ARM, and with
both servers. `cns` itself is tested on a real Windows. Linux makes it and its tests with `tests/windows/pack.sh`, and `tests/windows/run.sh` runs them there. It also runs the pages, the programs for Android in an emulator, those for Windows in Wine, and the games in Godot. Whoever starts it by hand, under "Actions", also gets a try on macOS, and `release.yml`
starts some programs and the game on a real Windows then.

## Release

1. Write the new version into `Cargo.toml`, run `cargo check` so that `Cargo.lock` has it too, and commit both.
2. `git tag v0.1.0 && git push origin v0.1.0`, with that version. GitHub then runs all tests, builds `cns` for Linux with both kinds of
   processors and for Windows, starts programs on ARM that were made on the other kind, and makes a draft, as `.github/workflows/release.yml` says.
3. Look at the draft under "Releases", and publish it. Nobody else sees it before.

`release/build.sh` makes the same archive for your own computer, in `target/download`. The archive has the licences of all libraries in it, and is tried before it counts. `release/README.md` is what others read there.
What [programs for other systems](docs/other-systems.md) need is in an archive of its own, by `release/systems.sh`. That is the same for all computers, and only has to be made again if something in it has changed:

```
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin aarch64-linux-android x86_64-pc-windows-gnullvm wasm32-unknown-unknown
export ZIG=$(release/zig.sh)
python3 release/android.py
python3 release/sdl.py
release/system.sh
sh release/systems.sh
sh release/build.sh
```

`release/extension.sh` makes the extension for VS Code, as a file in `editors`. For the Marketplace, this file is uploaded by hand, under the publisher `tylix`. Each upload
needs a higher version in `Cargo.toml`.

## Documents

- [Tutorial](docs/tutorial.md)
- [Language reference](docs/language.md)
- [Bytecode and VM](docs/bytecode.md)
- [Goals and roadmap](docs/roadmap.md)
- [Design decisions](docs/decisions.md)
- [Design for tasks](docs/tasks.md)
- [Design for tasks in a process of their own](docs/processes.md), which is not built yet
- [Design for effects](docs/effects.md)
- [Design for HTTP](docs/http.md)
- [Design for JSON from structs](docs/json.md)
- [Design for databases](docs/databases.md)
- [Design for native programs](docs/native.md)
- [Design for the low-level part](docs/low-level.md)
- [Design for tests and formatting](docs/tools.md)
- [Design for editors](docs/editor.md)

## Licence

cns-lang is under the [MIT licence](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), whichever you prefer.

What you write in it is yours. A native program also contains `cns-runtime` and the libraries that this uses, and for these parts,
their licences apply.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in
the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
