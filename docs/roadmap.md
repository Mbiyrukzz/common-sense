# Goals and roadmap

*Status: approved on 2026-12-25. It replaces the roadmap from the day before, which was only about backends. The
[open questions](#open-questions) are at the end.*

## What this is for

cns-lang, the Common Sense language, is for software that has to work: services, games, apps, and in the end operating systems. The worst mistakes
in all of these rarely show while programming. Two things happen at the same moment, an answer gets lost, or a package does something
that nobody expected. **cns-lang finds such mistakes before others do, and can repeat each of them.**

That is also the answer to why somebody should not simply use Rust, C++ or Zig. If we give it up to be a little faster, there is none.

It is for small teams who have nobody that only looks after these things.

## Goals

Each has a way to tell whether it is reached.

| Goal | Reached when | Today |
|---|---|---|
| **Mistakes show before they do harm** | For each kind in the [list](#mistakes-to-find), there is a program with it, and `cns run --seeds 1000 --faults` finds it in 10 seconds | 8 of 9 kinds |
| **A package does only what it may** | No package can use files, the network, a database, the environment or raw memory without `allow` | yes |
| **One language from server to kernel** | A service, a game on a phone, and a small kernel are written in it, with C and assembly only at the edges | services, a [game](../examples/blocks) for a computer, and a [small kernel](../examples/tiny) |
| **As fast as its uses need** | Programs that calculate take at most twice as long as the same in C, and a server answers 10,000 requests per second with a query each, on a laptop | [native programs](native.md#what-i-measured) with numbers and lists take 1 to 2 times as long as C. A native server answers 44,000 requests per second with a query each, and one in the VM 34,000 |
| **It can be learned in an afternoon** | Four of five people who know another language build the service of the tutorial in 3 hours, without help | nobody has tried |
| **The tools never make you wait** | `cns check` takes less than a second for 50,000 lines, and a program starts in less than 10 ms with `cns run` | 0.4 s, and 1.2 ms |
| **It can be trusted** | A security review by others finds nothing that lets a request harm the service. No crash of the VM or of native code for 6 months of real use | not started |

### Mistakes to find

| Mistake | Found today |
|---|---|
| Two tasks change the same thing at the wrong moment | yes |
| Tasks wait for each other forever | yes |
| A request is sent twice after a lost answer | yes |
| Something counts as done, although nobody has seen it | yes |
| Two tasks undo each other's changes to a file | yes |
| Half of a change stays in the database | yes |
| Two transactions overwrite each other | yes |
| The program ends in the middle, and starts again with what is there | planned for [0.9](#09-real-programs-rely-on-it) |
| An interrupt comes at the wrong moment | yes, with a [device that is simulated](language.md#trying-a-driver) |

### What it is not for

- **The engines themselves.** A game engine, a toolkit for apps and an operating system are projects of their own, each at least as large as
  the language. This roadmap makes them possible, and tries that out with a small one of each kind.
- Calculations with large tables of numbers. There are better languages for that.
- Many ways to do the same thing. A feature needs a mistake that it prevents, or a program that is too hard without it.

### What does not come

Large programs such as a browser may seem to need these. They can do without, so the answer stays no:

- **Calls to C++.** Each compiler has its own form for them, with exceptions, templates and destructors. What a system offers can also be called in C. For the rest, a few lines of C++ with `extern "C"` do it.
- **Memory that tasks share and change,** and atomics for it. [All that `--seeds` finds](#mistakes-to-find) depends on tasks sharing nothing that changes.
- **A garbage collector in the language.** Nothing needs one, as values [cannot contain themselves](decisions.md). An engine for JavaScript does, and can have its own, as a List of objects that name each other by number. A small one needed 56 ms for a million objects.

### Rules for the way there

1. **Whoever does not need the low-level part never sees it.** No example, error or tutorial for a normal program mentions small numbers or raw
   memory.
2. **Raw memory is marked and has to be allowed.** It is written as `unsafe` and is an [effect](effects.md), so `common.toml` says which packages
   use it.
3. **The VM stays,** for trying things out and for simulated runs. Everything in the language works in both, as far as it can.

## Roadmap

Each version is done when its last line is true, and not on a certain day. Everything larger gets a design first, as before.

### The trial

The first step of [native programs](native.md#steps): numbers, structs, functions and lists become native code.

*Done when* its test programs do the same as in the VM and are at least 10 times as fast.

*Done on 2026-12-25.* They are 12 to 29 times as fast, and 51 programs and any number of random ones do the same. So the rest of this roadmap holds.

### 0.2: a service that keeps its data

1. [JSON from structs and back](json.md). *Done.*
2. [Databases](databases.md#steps), steps 1 to 3: queries, transactions, and SQLite in real runs. *Done.*

*Done when* `examples/stock` keeps its stock and orders in SQLite, and can be killed at any moment without losing an order.

*Done on 2026-12-25.* A test kills it at least 20 times while customers order. At nearly every kill, some orders were on the disk, but the
customers had no answer yet. In the end, every answer was true, and nothing was sold twice.

### 0.3: native programs

[The other steps](native.md#steps): the whole language, on Linux and macOS, for processors by Intel, AMD and ARM.

1. Everything without tasks: maps, Strings, decimals, dates, JSON and files. *Done.*
2. Tasks and channels. *Done.*
3. HTTP and databases. *Done.* `examples/stock` is a single file of 7.5 MB now.
4. ARM and macOS. *Done* for ARM. macOS needs somebody with a Mac.

*Done when* every test program does the same in the VM and as a native program, and `examples/stock` runs as a single file.

*Done on 2026-12-25,* on Linux. 165 programs do the same with Intel and with ARM. macOS is still to be tried.

### 0.4: others can try it

This is the first launch, as a preview that says so.

1. The other steps for [databases](databases.md#steps): `Env.get` with the effect `env`, PostgreSQL, MySQL,
   simulated runs with both servers, and `--faults` for databases. *Done.*
2. Everything around the language: a licence, which is *done* (MIT or Apache 2.0), tests that run by themselves for each change, and `cns` to
   download for Linux and macOS, with the licences of the libraries that are in it. Tests and downloads are there, but have not run on GitHub yet. For
   macOS, both only start by hand until somebody has seen them work.
3. For each day: `cns new`, [`cns test`](tools.md), which finds the tests and runs them with many seeds, and `cns fmt`. *Done.*
4. An [extension for VS Code](editor.md), with colours and the errors of `cns check` while typing. *Done.* It is on the
   Marketplace, and comes with each release as a file.
5. [Queries are checked](queries.md) against the tables when compiling, also those that a function puts together. For PostgreSQL and MySQL, this
   needs a server for tests. *Done.*
6. Two or three programs of several hundred lines, to find what is missing or annoying in the language. What they need most is
   built before the launch, and the rest is written down. The programs are there: `examples/site`, `examples/caves` and `examples/rooms`.
   [What they need](programs.md) had five steps: tools, with arguments, exit codes, input and new folders, `?` for errors of another type,
   more ways to choose, such as `if let` and `match` for Strings, more for Lists, such as an order of one's own, and small structs
   that are copied. *Done.*
7. A [tutorial](tutorial.md) that builds one service from nothing, with a mistake that `--seeds` finds. It is written, with a second mistake that needs a
   lost answer to show. A test follows it step by step, so it stays true. Nobody has tried it yet.

*Done when* four of five people get through the tutorial in 3 hours without help.

### 0.5: the low-level part

Its [design](low-level.md) says what each of these looks like, and has the steps.

1. [Small numbers](language.md#small-numbers) with and without a sign, Floats with 32 bits, and operations on [bits](language.md#bits). *Done.*
2. [Bytes](language.md#bytes), [arrays](language.md#arrays) with a fixed size, and structs whose [layout](language.md#layout) in memory is fixed. *Done.*
3. [Constants](language.md#constants), and [functions as values](language.md#functions-as-values). *Done.*
4. [Calls to C](language.md#calls-to-c), and from C. *Done,* with `examples/blocks`, a game that SDL 3 draws.
5. [Raw memory](language.md#raw-memory), marked and allowed as above. *Done.* In the VM, each access is checked.
6. [Programs without an operating system](language.md#programs-without-a-system): no files, no memory that is there by itself, and interrupts. In simulated runs, these come at random
   moments. *Done,* with `examples/tiny`, a small kernel.

1 to 3 are useful for services too, and also work in the VM.

*Done when* there is a small 2D game for Linux, and a small kernel that starts in an emulator, answers the keyboard and switches between two programs.
A change to the game shows in less than a second.

### 0.6: more systems, and all cores

1. [Several cores](cores.md). As tasks share nothing that changes, they can run at the same time without new rules for programs. The design says
   what that costs, and has the steps. *Done.*
2. [Building for another system](other-systems.md) than one's own. *Done* for Linux. Programs for macOS can be made, but nobody has started one yet.
3. [Windows and Android](windows-android-tv.md). Android TV comes with that. Programs [for Android](language.md#on-android) can be made, and [apps](language.md#apps-on-android) with a window. For Windows, there are [programs](language.md#on-windows) and [apps](language.md#apps-on-windows) too, and [`cns` itself](language.md#cns-on-windows) runs there.
4. [TVs that only run web apps](windows-android-tv.md#web), by way of WebAssembly. Samsung supports it since 2020. For LG, it has to be tried out. The game already runs [in a browser](language.md#windows-in-a-browser), also with fingers, and there are files for both [kinds of TV](language.md#apps-on-a-tv). But nobody has tried it on one yet.

*Done when* the game of 0.5 runs on Windows, a phone and a TV, from the same source.

### 0.7: 3D games and apps

Its [design](3d-and-native-ui.md) says what each of these looks like, and has the steps.

1. 3D games with [Godot](language.md#games-with-godot), a free engine. It draws, and the game is written in cns-lang, with scripts that its editor knows. They can call all [functions of Godot](godot-functions.md), and get its signals. Tasks in a game are still missing.
2. [Vectors](language.md#vectors), and [more for Float](language.md#calculating-with-float), such as `sqrt`, `sin` and its bits. *Done.* Lists of [small numbers](language.md#small-numbers) are small in native programs, for pictures and fonts. *Done.* Pictures, fonts and sounds can be a part of a program.
3. Apps with buttons, lists and text fields, from one source for computers, phones and browsers. Tests can press the buttons without a window. A map, a chart or a page is an [area that the program draws](3d-and-native-ui.md#an-area-that-the-program-draws).
4. A small 3D of our own, for browsers and small games.

Its first steps came before Windows in 0.6, as they showed that Godot can load what `cns` makes.

*Done when* somebody has walked across an island of 4 × 4 km on a PC and on a phone, and somebody uses an app with such a UI each day.

### 0.8: services that speak their own protocol

Its [design](connections.md) says what the first three look like, and has their steps.

1. Errors that end only one task, for programs that have to go on.
2. Connections over TCP, for services and for calling others, also in simulated runs and with `--faults`.
3. TLS for both sides, from the start or in the middle of a connection.
4. WebSockets, so that a page in a browser hears at once when something changes. They need a design of their own first.

*Done when* `examples/post`, a small mail server, takes messages from Python's `smtplib` with TLS, and can be killed at any moment without losing one that it has accepted.

### 0.9: real programs rely on it

1. What running a service needs: logs with levels and times, and numbers for monitoring.
2. The program ends at random moments in simulated runs, and starts again.
3. [A copy of a SQLite database](backups.md) while the program uses it, for backups. Today, a copy of the file alone can be [without the last changes](language.md#databases-in-real-runs).
4. [Searching in texts with SQLite](text-search.md), by way of its FTS5. Today, making such a table is an error.
5. Packages that can be downloaded, with fixed versions and their effects visible before.
6. [Tasks in a process of their own](processes.md), which the system has locked in, for files and pages by strangers. The design is approved.
7. Whatever the people who tried 0.4 needed most.

*Done when* a service of our own has run for 3 months, and there is a simulated run for each mistake that it had. The game can be
downloaded, and people have played it for as long.

### 1.0: others can rely on it

1. A promise: programs for 1.0 compile and do the same with every 1.x.
2. A security review by somebody from outside, and all that it finds is repaired.
3. A way to report security problems, and to hear about them.

*Done when* three programs by other people have been in use for 6 months.

### Later, if measurements or users ask for it

iPhones, [actors](tasks.md#choices), streams, MariaDB, OpenAPI, compiling faster with Cranelift, and consoles, which need a contract
with their makers.

## Why in this order

**The trial comes first.** It is the part that can fail, and all others depend on it. Everything that is added to the language before it may
have to be built a second time.

**Then the database.** It was half finished, and only worked in simulated runs. A step that is almost there is worth more
than one that has just begun.

**Native programs before the launch.** A single fast file is a reason to try a new language, and is easier to pass on than a file that needs `cns`.

**PostgreSQL and MySQL still before the launch.** Most people who try the language already have one of them. But they are not needed to
find out whether the rest works, so they come after native programs.

**The launch before the low-level part.** Otherwise it would take very long until somebody else tries anything. For a service,
nothing is missing by then.

**A game first, with a very small kernel next to it.** A game needs the fewest new parts, and people can see it. It shows whether calls to C and speed are good enough. The kernel shows
whether the language can do without all that a system offers. If that came later, the library beneath the language might have to be built again.

**Connections after games and apps, and before real programs rely on it.** A mail server of our own is planned, and needs all of 0.8. What comes with 0.9, such as a program that ends at random moments, is best tried
with such a service.

**No dates.** How long the first versions take depends on work. For 0.9 and 1.0, it depends on months of real use that nobody can
speed up.

## What it costs

- **The whole way is several times as long** as the one for backends alone. Languages of this kind took many years until others
  relied on them.
- **Everything new is built twice,** for the VM and as native code. The library that both share makes this less.
- **A safety net gets a hole.** A mistake in `cns` can harm the memory of a native program. [How to trust it](native.md#how-to-trust-it)
  says what we do about it.
- **The language gets larger.** The first rule above is there so that beginners do not notice.
- **Some of it cannot be done with code alone.** macOS and iPhones need a Mac to test on, and phones and TVs have to be there as well.

## Open questions

These need a decision by the owner of the project.

| Question | By | Suggestion |
|---|---|---|
| Who has a Mac, and which phone and TV do we test on? | 0.4, 0.6 | computers that can be rented for the Mac, real devices for the others |
| Which service of our own runs on it first? | 0.9 | a small one that would not hurt if it stops |
| Who does the security review, and who pays for it? | 1.0 | |
