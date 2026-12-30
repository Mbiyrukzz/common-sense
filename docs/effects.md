# Effects

*Status: implemented for files, the network and databases. How to use it is in the [language reference](language.md#effects).*

An effect is something a function does to the world outside of the program, such as using files. The compiler
works out which functions have which effects, and a package gets only those that it is allowed. This document
says how that looks, and in which order to build it. [Choices](#choices) gives the reasons.

## Example

A project uses the package `report`:

```
// report/src/lib.cns
pub fn table(rows: List<String>) -> String {
    return rows.join("\n")
}

pub fn save(path: String, rows: List<String>) -> Result<Int, FileError> {
    return File.write(path, table(rows))
}
```

```
// shop/src/main.cns
import report

fn main() {
    match report.save("orders.txt", ["tea: 2", "cake: 1"]) {
        Ok(size) => print("wrote ${size} bytes")
        Err(error) => print("cannot write orders.txt: ${error}")
    }
}
```

With `report = { path = "../report" }` in its `common.toml`, this project does not compile:

```
[E0602] Error: `report` is not allowed to use files
   ╭─[ src/main.cns:4:11 ]
   │
 4 │     match report.save("orders.txt", ["tea: 2", "cake: 1"]) {
   │           ────────────────────────┬───────────────────────
   │                                   ╰───────────────────────── this leads to `File.write`
   │
   ├─[ ../report/src/lib.cns:6:12 ]
   │
 6 │     return File.write(path, table(rows))
   │            ──────────────┬──────────────
   │                          ╰──────────────── here
   │
   │ Help: if it should be, write `report = { path = "../report", allow = ["fs"] }` in common.toml
───╯
```

If the project only called `report.table`, there would be nothing to allow. And if a new version of `table`
started to write files, the project would no longer compile, and the error would say where.

## Which effects there are

| Effect | A function has it if it |
|---|---|
| `fs` | uses files |
| `net` | uses the network |
| `sql` | uses a database |
| `env` | reads environment variables or [arguments](language.md#arguments) |
| `raw` | [calls C](language.md#calls-to-c), or uses [raw memory](language.md#raw-memory) |

`fs` came first, with the [functions for files](#files). `net` came with [HTTP](http.md), and `sql` with
[databases](databases.md#effects). Opening a database in a file is `fs` as well. `env` is there
because passwords are often in environment variables. `raw` came with the [low-level part](low-level.md). C can do all that the others can, and more,
so whoever allows it trusts the package with everything.

`print`, the clock and `sleep` are no effects. They reach only whoever runs the program, and `--now` and
`--seed` already control the clock.

When there is a function that starts other programs, this should become an effect too (`run`), as they can do anything.

## Effects of a function

A function has an effect if it calls a built-in function that has it, or another function that does. `spawn`
counts like a call. Nothing about this is written in the source, and inside of a project it changes nothing:
any function can use files, and its callers stay as they are.

`cns effects` shows the effects of the project and of each package, each with the shortest way there:

```
$ cns effects
shop      fs    main (src/main.cns:4:11) > report.save (../report/src/lib.cns:6:12) > File.write
money     none
report    fs    save (../report/src/lib.cns:6:12) > File.write
```

It also names what is allowed but not used:

```
Allowed in common.toml, but not needed:
    `money` may use files
```

## What a package may do

```
[dependencies]
money = { path = "../money" }
report = { path = "../report", allow = ["fs"] }
```

- Without `allow`, a package has no effects.
- What counts are the functions that are called, with everything they lead to. If `report` itself
  uses a package `disk` for its files, `allow` has to be in both lines: that of `report` in this project, and that
  of `disk` in `report`. So nothing gets an effect that a package on the way does not have.
- A line is about the calls from the project it is in. Another package that also uses `report` has a line of
  its own.
- The project itself can do everything. So can a file that is run without a project.
- All files that are imported are checked, also functions that nobody calls, as with every other error. If `cns check`
  accepts a package by itself, a project that uses it gets no errors inside of it.
- Each missing effect of a package is reported once, at the first call that needs it.

Importing a package never runs any of its code, so the calls are all there is to look at.

### Methods that a package calls

```
// jobs/src/lib.cns
pub trait Job {
    fn run(self) -> Bool
}

pub fn retry<T: Job>(job: T, times: Int) -> Bool {
    for _ in 0..times {
        if job.run() { return true }
    }
    return false
}
```

```
// shop/src/main.cns
struct Export: jobs.Job {
    path: String

    fn run(self) -> Bool {
        return match File.write(self.path, "done") {
            Ok(_) => true
            Err(_) => false
        }
    }
}

fn main() {
    print(jobs.retry(Export { path: "export.txt" }, 3))
}
```

`jobs` needs no `allow`. It does call `run`, but it was the project that wrote this `run` and handed it over.
**A method that is called through a trait counts for the code that chose the type.** Here that is
`main`. If `Export` came from another package, that package would need `fs` in the project's `common.toml`.

The same goes for `to_string` of a type with an open type parameter.

### Types from packages that are not listed

A function of `report` can return a value whose type is from `disk`, without the project listing
`disk`. The project can call its methods. For their effects, there has to be a way from the project to `disk`
on which every line allows them. As soon as the project lists `disk` itself, only that line counts.

## Files

| Call | Gives |
|---|---|
| `File.read(path)` | `Result<String, FileError>`: the whole text |
| `File.write(path, text)` | `Result<Int, FileError>`: the size in bytes. Replaces what was there |
| `File.append(path, text)` | the same, but adds at the end |
| `File.list(folder)` | `Result<List<String>, FileError>`: the names in it, in the order of `sort` |
| `File.remove(path)` | `Result<Bool, FileError>`: whether there was such a file |

```
enum FileError {
    NotFound
    NotAllowed          // by the system
    NotText             // not valid UTF-8
    Failed(String)      // anything else, in the words of the system
}
```

- `FileError` is built in and has a text form. `File` and `FileError` can no longer be names of other types.
- Paths start at the folder in which the program was started.
- Only normal files can be read. A device or pipe could hold up the program forever.
- What is read counts for `--memory`. The size is checked before reading.
- `Ok` means that the system has the text. If the power fails right afterwards, it can still be lost.
- While a file is read or written, the task cannot be stopped in the middle of it. In the VM, all others wait meanwhile.

Files are the one thing that two tasks can change at the same time: both read a number, add 1, and write
it. With `--seed`, a turn can end before each of these calls, so `--seeds` finds such mistakes.

### Simulated runs

With `--now`, `--seed` and `--seeds`, programs read the real files, but what they write stays in memory and is gone at
the end. They see their own changes, and the disk stays as it was. Otherwise the second
seed would start with what the first one left behind, and no run could be repeated. After
such a run, `cns` says on stderr which files would have changed; with `--seeds`, only for the run that it shows.

## What effects do not do

- An effect is all or nothing. A package with `fs` can use every file that the program can.
- A package without effects can still calculate something wrong, never end, or `print` what it was given.
- A package can ask for an effect, if someone listens: a task of the project that writes everything it receives
  from a channel to a file also does so for a package that has this channel.
- Packages are checked by the compiler. A `.csbc` file says nothing about them, so whoever runs one has to trust all of it,
  like any other program.

## Choices

**Effects are not written in the source.** If they were part of a declaration, functions would be split into kinds,
which is the reason why there is no `async`. A function deep down that starts to use a
file would change every function above it. Between packages this is exactly what should be noticed, and
so that is where it is checked.

**Changing the body of a function can now break a caller in another package.** So far it never could. It happens
only if the function gets a new effect, and preventing that from going unnoticed is the purpose.

**Only the user of a package writes something.** A package could also declare its effects, but the compiler
knows them already, and the two could disagree. Once packages are downloaded, effects should be
visible before that. Then they can be worked out when a package is published.

**What is called counts, not what a package contains.** A package with a hundred functions, of which one uses files,
would otherwise need `fs` everywhere. If most packages need everything, everyone allows
everything without reading it. It would also depend on which files of the package someone else imports whether a
project compiles.

**Methods called through a trait count for whoever chose the type.** If they counted for the package
that calls them, `jobs` would need every effect that any job has, and `allow` would say nothing about `jobs`.
If they counted for nobody, a package could hand its own type to another one and so use files without being
allowed. If functions become values one day, the same rule fits: what they do counts for the code that wrote them.

**No difference between reading and writing.** A package that can read every file is not harmless, and most that
use files do both. Which files they are matters more, and could be added without changing
what `allow = ["fs"]` means.

**`print` is no effect.** A line in `common.toml` for each package in which someone looks for a mistake would teach
people to allow without thinking. The price is that a package can write what it was given into the logs.

**An `allow` that is not used is no error.** Which functions are called changes all the time while programming,
and `common.toml` would have to change with it. But it is a door that stands open, so `cns effects` shows it.

**Checked when compiling, not when running.** A mistake then shows before the program does anything, and
running costs nothing. The VM would have to know for each call on whose behalf it happens.

**Files hold up all tasks.** Threads that wait for the disk would make runs depend on how fast it is. On a laptop, a file of 4 KB
takes about 0.03 ms to read and 0.05 ms to write, and one of 10 MB takes 8 ms and 33 ms. Reading takes longer if the
system does not have the file in memory. For the network this would not do. There only the task that waits will pause.

**`raw` does not count as all the others.** C could use files too, and nobody would know. But then `cns effects` would show five lines for each package that asks a library for a
colour, and none of them would say more than `raw` does.

**Files before HTTP.** Effects need something that has them, and files are small enough not to hide mistakes in the
rules.

## In the compiler and the VM

- The type checker notes the calls in each function, in generic code as written. Where a type is chosen, the methods
  called through its traits are filled in. I tried this out: for the 103 test programs and examples that compile and 2,000 random
  ones, the result was exactly what the finished code calls. It took a tenth of the time of type checking.
- It has to go from the functions that are called to those that call them. Repeating until nothing changes is simpler, but took 7
  seconds for 20,000 functions that call each other in a row. Now it takes 0.03. It also goes from short ways to longer ones, so the
  first way it finds is the one to show.
- I also tried the rules for packages on 335,000 small random models of programs. 212,000 were accepted, and 19,000 of
  these use effects in packages. In none could code have an effect that was not allowed on the way to it. When
  I ignored the types handed to other packages, that happened in 1,200.
- The same test on 3,000 random projects, with the real compiler: 2,311 are accepted, 584 of them with files. In all of these, the
  finished code uses files only where every line on the way allows it. In the others, each error is at the first call that needs
  the effect, and the way it shows leads from there to the file.
- Modules know their package, and packages know what they allow.
- The functions for files are native functions, which go through `Host` like the clock. There is one implementation for
  the disk, and one that keeps changes in memory. The bytecode gets a new version, but contains nothing about effects.
- The compiler already had an `Effect`, for the order of evaluation. That is an `Action` now.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. *Done.* `File` and `FileError`, on the disk and simulated. *Test:* random operations give the same results on
   both, and a simulated run leaves the disk alone. `--seeds` finds two tasks that count in the same file.
2. *Done.* The effects of each function, and `cns effects`. *Test:* for all test programs and random ones they are what the
   finished code calls. 20,000 functions that call each other in a row take no noticeable time.
3. *Done.* `allow`, and the error. `cns effects` names what is allowed but not used. *Test:* random packages, some allowed too
   little. Those that are accepted use only what is allowed on the way, and in the others the error names a call that
   really leads there.

Left for later: limiting `fs` to folders and `net` to addresses, `run`, a project that forbids itself an
effect, failures of files with `--seed`, and more functions for files: those that are not text, making folders, renaming,
sizes and times.
