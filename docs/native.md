# Native programs

*Status: approved. All [steps](#steps) are done, except for macOS. What programs can use is in the
[language reference](language.md#native-programs).*

So far, programs run in the VM. A native program runs directly on the processor, is a single file, and needs no `cns`. That makes
it many times faster, and it is the first thing that games, apps and operating systems need. The [roadmap](roadmap.md) says what
comes after it. This document says how native programs are made, what they have in common with the VM, and in which order to
build it. [Choices](#choices) gives the reasons.

## Example

```
$ cns build --native
$ ./shop
```

| Command | Does |
|---|---|
| `cns run` | the same as today, in the VM. For writing and testing a program |
| `cns build --native [file] [-o out]` | makes a program for this computer |
| `cns run --native [file] [-- arguments]` | makes it in less time, and starts it. For trying it while writing |
| `cns build --c folder [file]` | writes the C, and stops there |

`cns` turns the program into C, and the C compiler of the computer does the rest. That is `cc`, or what `CC` names. Only
`cns build --native` needs one. If there is none, the error says how to install it.

## What stays the same

**A program does the same in the VM and as a native program.** Where that is not so, it is written here, or it is a bug.

- It prints the same, down to the last digit of a Float.
- It stops for the same reasons, with the same codes, and shows the active calls:

```
[R0008] Stopped: no element 3, as they go from 0 to 2
  in inner (deep.cns:2:12)
  in outer (deep.cns:5:12)
  in main (deep.cns:9:11)
```

- Int overflow and positions in a List are always checked. There is no build without checks.
- All errors when compiling are the same, also those for `allow`.
- On one core, tasks take turns in the same order as without a seed. Both use the same code to decide who is next, and who waits for which request or
  database.
- An error in a request ends only that one. The client gets a 500, and the server goes on.

These are different:

| | In the VM | Native |
|---|---|---|
| `--seed`, `--seeds`, `--faults`, `--now`, `--budget` | yes | no. Mistakes are looked for in the VM |
| Tasks | take turns on one core | run on [all cores](cores.md), so two that print can do that in any order |
| Nested calls | up to 200,000 | as many as fit in 256 MiB, and in 1 MiB for each other task. Then it is R0003 as well |
| [Calls to C](language.md#calls-to-c) | stop the program | yes |
| Memory | counted roughly | counted as allocated, so R0010 can come a little earlier or later. `--memory` is given when building |
| A mistake in `cns` itself | cannot harm the memory | can. See [How to trust it](#how-to-trust-it) |

## What the C looks like

It is made from MIR, like bytecode. This is the step of the compiler in which every value has a place of its own, and every step
and check is written out.

- **Values.** An Int is an `int64_t`, a Float a `double`, a Bool a `bool`. As in the VM, each value in a struct is a variable of
  its own, so the C compiler can keep it in a register.
- **Functions.** Each version of a generic function is a C function. One that gives several values, such as a function with a `mut`
  parameter, returns a C struct.
- **Lists.** The elements are in one piece, as C structs with exactly the types they need. A Bool takes 1 byte there and not 8 as in the VM.
- **Strings, lists and maps** [count references](cores.md#how-it-works), and are copied when they are changed while somebody else has them. Programs cannot
  tell, as in the VM. Whoever [only looks at one](cores.md#how-it-works) does not count.
- **Checks.** Each operation that can fail is followed by its check, with the place in the source.
- **Places.** The C says for each line which line of the source it is from. So a debugger shows the `.cns` files.

Some things that C leaves open are fixed. Overflow never happens unchecked, a Float is never calculated with more digits than it
has, and nothing depends on how C orders two calls in one expression, because there is only one operation in each statement.

## The library

Some of what a program needs is not worth writing as C each time: printing numbers, reading text, decimals, dates, JSON, files,
HTTP, TLS and SQL. All of it exists in Rust, for the VM. It becomes a library that is linked into native programs, so both do
the same because it is the same code. The library is inside of `cns`. A program only gets the parts that it needs:

| A program | Takes up |
|---|---|
| without tasks | 0.5 MB |
| with SQLite | 3.7 MB |
| with HTTP and TLS | 5.0 MB |
| with both, such as `examples/stock` | 7.5 MB |
| with PostgreSQL or MySQL | 7.4 MB |

This is with a processor by Intel or AMD. On ARM, the smallest take up 1.3 MB, and `examples/stock` 6.5 MB.

What has to be fast is in the C itself: elements of lists, counting references, and comparing Strings.

## Tasks

Any function may wait, and only its own task pauses. That stays so. In the VM this is simple, because calls are in its own memory.
In a native program, **each task gets a stack of its own**, and to change tasks means to change the stack. This takes a few lines of
assembly for each kind of processor. There are those for Intel and AMD, and for ARM with 64 bits.

- A task has 1 MiB of addresses for its stack, but only takes the memory that it uses, at least 4 KB. The system needs another 2 KB for each.
- Each function that calls others checks at its start that there is enough room left.
- When a task is done, the next one gets its stack. Up to 1,024 of them are kept, with 16 KB each.
- The end of a turn is counted as in the VM: 1,000 calls, loop iterations and uses of channels and files. So it is at exactly the same
  place in the program.

Which task is next, who waits for what, and who has to be stopped is decided by code from the VM. The stacks, and changing them, are in C.

**Stopping a task has to free what it holds.** That goes for `cancel`, for leaving a `scope` early, for a request that takes too long, and for an
error in the answer to one. In the VM, all of a task is in one place. In C, it is spread over the stack. There are two ways to clear it:

- **Somebody else stops the task.** That is only possible where it can wait. So after each call that can wait, the function looks whether its
  task is being stopped, and returns if so. Whoever stops a task changes to its stack for that, and goes on once all of its functions
  are left. Only programs that start tasks have these checks.
- **There is an error in it.** That can happen nearly everywhere, such as in each calculation that can overflow. A check after each of these would be
  slow, so this works like an exception in C++: the stack is taken apart from outside, with tables that the C compiler
  has written. As long as there is no error, this costs no time, and about 1 KB for each program.

In both cases, each variable frees what it holds when its function is over. The C compiler does this, with an attribute that GCC and Clang have. So between
any two steps, each object has to belong to exactly one variable or to another object.

When memory runs out, that is such an error too. So each function first makes sure that there is enough for all that it does, and only then
changes anything.

## Without a system

A [program without a system](language.md#programs-without-a-system) is made from the same C and with the same library. That library was made for Linux, and also calls about 60 functions of it, such as `write` and `malloc`. A file in C has what is
there instead, `cns_bare.c`: the start of the processor, memory, time, the serial port and these functions. So there is no second version of the library, and what works on Linux works here too.

- **The start** is as in the [Multiboot](https://www.gnu.org/software/grub/manual/multiboot/) standard, which QEMU and GRUB know. The file is still an ELF file, so `gdb` can use it.
- **Memory** is given out in pages of 4 KB. Small blocks share one with others of the same size. Large ones have addresses with much room after them, so a List can become larger without a copy: only the addresses of its pages change. A page of a stack is
  there from the first time that somebody uses it.
- **The last 256 KB are kept back.** If only these are left, the next object is an error, and the report can still be made.
- **An error of the processor** has a stack of its own, and shows the calls as any other error. For that, each use of raw memory says where it is, which other native programs leave out.
- **An interrupt** only notes from which line it came, keeps that line quiet, and sets the rest of the turn to 0. The function for that is the same for all, and never runs code of the program. When the turn ends, the task that waits for the line goes to the front of the
  queue. If all tasks wait, the processor rests until the next one.
- **Names.** C that belongs to the program can have functions called `read` or `write`. So these are renamed in the library when it is put together with `cns_bare.c`, which is done once and kept.

`cns run --native` needs 0.25 s for a program that has not changed, most of it for the start of QEMU. After that, it is as fast as on Linux: `tests/speed` takes the same time, and 0.15 s more for the start.

## Calls to C

What a program can do with them is in the [language reference](language.md#calls-to-c). In the C that `cns` writes, each function that somebody declares becomes a small function that
passes the values on:

- **It has a name of its own, and the real one stands there only as a text** for the linker. So it does not matter if a header has declared the same function in another way, or two files of the
  program have. All other names in this C start with `cns_`, and no function in C can be declared with such a name.
- A struct is taken apart in this C, as each of its values is a variable. For the call, it is put together as C has it. If the elements of an Array are there in one piece already, C gets
  these, and nothing is copied.
- A String gets its zero in a copy: on the stack if it is short, and otherwise in memory that is freed after the call, also if an error ends it.
- What C calls is again a small function, one for each function that the program uses as a value of this type. A number that is not in the table cannot come from anywhere.

**The stack.** C does not check how much of it is left. So this happens before each call: there have to be 2 MiB. As a task had only 1 MiB so far, each has 8 MiB of addresses in programs that call C. They still take only the
memory that they use.

**The library** does not have to be there with its link for developers, such as `libSDL3.so`. If the C compiler does not find it, `cns` looks for `libSDL3.so.0` in the list that the system has.
If a function is missing, the linker says so, and `cns` finds the line in which it is declared.

**`cns run --native`** keeps the program in `~/.cache/cns`, with what it was made from. That includes each C file as the preprocessor leaves it, so a change in a header counts as well. If all of it is the same, the program
starts after 0.08 seconds. It takes the place of `cns`, so it gets signals and the input itself, and its exit code is that of the program.

## How to trust it

Until now, no mistake in the compiler could harm the memory of a program, because the VM has no `unsafe` code. With native programs this is no
longer true, so finding such mistakes is a part of each step:

- **The VM checks the native programs.** Every program in `tests/conformance` has to do the same in both. So do random programs, as
  many as time allows.
- **The bytecode is still made and verified** for each native build. So whatever the verifier finds in the VM's version, it also
  finds here.
- **In tests, programs watch themselves.** They count all objects, which have to be gone at the end, overwrite memory that was
  freed, and look whether anything was written after the end of an object, and whether all that another task gets is
  [marked](cores.md#how-it-works). The C is also compiled with the checks that C compilers
  have for undefined behaviour.
- **Planted mistakes.** As for the steps before, the tests have to notice them. For the first step, I planted 38 in the compiler, the
  C and the library. Eight were not noticed at first, and led to `tests/conformance/shared_values.cns`. One still is not: freeing
  nested lists with recursion, which only fails with millions of them inside of each other. For the second step, I planted about 100 more.
  Those that were not noticed at first led to `maps_many.cns`, `maps_memory.cns` and `json_loops.cns`. The ones that still are not
  only cost time or memory, or change nothing.
  For tasks and channels, there were 39. Five were not noticed at first, such as a function that goes on although its task was stopped. Now
  all of them are.
  For HTTP and databases, there were 47, and 19 were not noticed at first. Eight of these change what a program does, such as a transaction that stays open if
  there is no memory for its link. Now all eight are noticed. The other eleven only cost some memory for a moment, or change nothing.
  For several cores, there were 80, see [the steps](cores.md#steps). All that can do harm are noticed.
- **Several threads are tested with programs that must give one result.** Random ones start tasks, send, wait and cancel in all ways, and compare what comes out with what has to.
  GCC watches some of them, and reports if two threads use the same place without a lock. See [Several cores](cores.md#how-to-trust-it).
  Others have a server and all who ask it in one program, with requests that fail in each way, or move money between accounts, or write files that others read just then, and count whatever is wrong.
- **The tests of the real server, the client and real databases run twice,** the second time with native programs. This includes 10,000
  connections, clients that send nonsense or go away, and programs that are killed while they change a database.
- **Memory runs out everywhere.** A service does a bit of everything for each request, while the program holds more and more memory. So at some
  point there is not enough for a request, each time at another place. The other requests go on, and nothing may be left at the end.
  Another service leaves only a certain number of bytes before each thing it does, and a few more in each run. So the memory also runs out
  between two results of the same call.
- **ARM is tested with an emulator.** This needs about an hour for everything. I also planted mistakes in the assembly. If a register for Floats was not
  kept, nothing noticed it at first. Intel has no such registers, so no test had thought of them. Now `task_floats.cns` does.
- **Tasks are stopped everywhere.** With a clock that moves whenever somebody looks at it, a time limit ends at every turn, one after
  another. After each of these runs, nothing may be left, and what was printed has to be the same as in the VM.

## What I measured

After the second step, on a laptop, with everything that belongs to starting a program. They are in `tests/speed`:

| Program | VM | Native | Times as fast |
|---|---|---|---|
| `fib`: calls that do almost nothing else | 1046 ms | 85 ms | 12 |
| `particles`: 100,000 of them, moved 60 times | 545 ms | 20 ms | 28 |
| `matrix`: 200 × 200, multiplied | 302 ms | 13 ms | 24 |
| `bodies`: 100 that attract each other, 100 steps | 134 ms | 6.5 ms | 20 |
| `sieve`: primes up to 5 million | 473 ms | 35 ms | 13 |
| `stock`: a map that changes all the time | 205 ms | 33 ms | 6 |
| `words`: takes a long text apart, counts and sorts the words | 126 ms | 68 ms | 2 |

The same in C, written by hand, takes 36 ms for `fib` and about 24 ms for `particles`.

Strings and maps gain much less than numbers, because the VM already does that part in Rust. It is the same for JSON: reading and writing a list
of 5,000 objects 20 times takes 369 ms in the VM and 211 ms in a native program.

Before the first step, I wrote a simple translator from bytecode to C to try this out. The rest of the numbers here are from that one. With 8 bytes for a
Bool instead of 1, `sieve` took 128 ms. Such times vary by up to a third for no other reason than where the code ends up in memory.

| What it costs | Result |
|---|---|
| Check of the stack | 60% for `fib`, nothing I could measure for programs that do more in each function |
| Keeping the active calls | 51% for `fib`, and nothing for the others |
| Counting turns, and a way out after each call | see below. Only programs with tasks have it |

With tasks, after the third step:

| | VM | Native |
|---|---|---|
| 400,000 numbers go through two channels, one at a time | 95 ms | 32 ms |
| 80,000 short tasks, 200 at a time | 214 ms | 35 ms |
| 100,000 tasks that wait | 80 MB | 430 MB, and 200 MB in the system |

Services, after the fourth step. A small program in C sends requests on 64 connections, and runs on the same computer:

| | VM | Native |
|---|---|---|
| `examples/stock` with `GET /stock/tea`, which needs a query | 34,000 per second | 44,000 per second |
| Time of the processor for each of them | 71 µs | 54 µs |
| Most memory | 11 MB | 7.6 MB |
| A service that only answers with a little JSON | 27 µs each | 21 µs each |

Most of the work for a request is in HTTP and SQLite, which are the same in both. So native programs gain most where the service itself has
something to calculate. The numbers per second are the best of four runs. When the computer did something else, they were up to half as high.

The programs from above take this long if they also start a task: `matrix` 25 ms instead of 13, `sieve` 47 instead of 36, `particles` 25
instead of 21, `fib` 95 instead of 82, and the others as long as before. In `matrix`, the C compiler calculates several numbers at once, but not in a loop that
counts its rounds.

**The C compiler is slow.** For a program of 10,400 lines, which `cns check` reads in 0.04 seconds, GCC takes 26 seconds in one piece. So the C
is divided by file, and what did not change is used again:

| Eight files, four at a time | Time |
|---|---|
| The first time | 12.7 s |
| After a change in one of them | 3.8 s |
| Without a change | 0.15 s |

This is also why `cns run` stays the way to try something out.

## Choices

**C, and not machine code.** There is a C compiler for every system that the roadmap names, from phones to a kernel, and it is
often the only one that the maker of the system supports. It has been improved for decades. And one can read what comes out. The price
is the time it takes, and that it has to be installed. Cranelift would be faster at compiling and is written in Rust, but its code is
slower, and it does not support every processor. LLVM would make code as fast as C does, but is a very large thing to
depend on. As everything before the last step stays the same, one of them can be added later.

**The VM stays.** It starts in a millisecond, needs nothing else, and can repeat a run exactly. Neither a C compiler nor a native
program can do this. The price is that everything new in the language is built twice. What only calculates or talks to the
outside is in the library, and so is built once.

**From MIR, and not from bytecode.** My test used the bytecode, and that works. But its registers all have 64 bits, and small numbers and raw memory,
which come with the low-level part, have no place there.

**No build without checks.** Most languages offer one, and then programs are tested with checks and used without. The
checks are part of the times above. Where they are too slow, the C compiler can often prove that one is not needed, and we can help it.

**A stack for each task.** The other way is to turn each function that may wait into one that remembers where it was. That needs less memory,
and no assembly. But a turn could then only end where a function waits, so a long calculation would hold up all others, and tasks would take
turns in another order than in the VM. 100,000 tasks at once are rare, and 4 KB for each is still less than a thread takes.

**The active calls are kept while running.** They could also be worked out from the stack when a program stops, which costs nothing before that.
But this works differently on each system, needs extra information in the program, and would not give the column. If it
turns out to be too slow in real programs, it can be changed without anybody noticing.

**`unsafe` in one place.** The rule was to have none unless measurements speak for it. They do, and Rust and C cannot call each other
without it. It is only allowed in a new crate for the library, where C hands over memory, and nowhere else.

**One level of optimization for `cns build`.** `-O2`, always. `-O1` saved a third of the time to compile, but the programs took up to 2.3 times as long. Those who
want to wait less can use `cns run`, or `cns run --native`, which uses `-O1` since there are [games](low-level.md#choices).

## In the compiler

- `cns-ir` gets a second way out of MIR, next to `codegen.rs`. Both use the same order of blocks, so that turns are counted alike.
- `cns-runtime` is new: the library, and the C that goes into each program.
- The code for decimals, dates, text and JSON is where the VM and the library can both use it. Files, HTTP and SQL have moved out of `cns-cli` into
  `cns-system`.
- The library for native programs is built with exceptions, and the VM without them: there, they would make simple loops 60% slower.
- Text in the source becomes text in C, so each character that could mean something there has to be written as a number.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. **The trial.** *Done.* Numbers, Bool, String constants and `"${...}"`, structs, enums, functions, generic code, lists, `print`, and stopping
   with the active calls. If a program needs more, the error says what is missing. This covers at least 46 of the 149 test
   programs and examples that compile. *Test:* these do the same in the VM and as native programs, and so do random ones. `particles`, `matrix`,
   `bodies`, `sieve` and `fib` are at least 10 times as fast as in the VM.
2. *Done.* Maps, everything that Strings can do, decimals, dates, JSON and files, and the limit for memory. The C is divided by file, and parts that did
   not change are used again. *Test:* all programs without tasks. Text with every character arrives as it was. These were
   113 of the test programs and examples.
3. *Done.* Tasks and channels. *Test:* all programs that need no seed print the same in the same order. Tasks that are stopped at every
   possible point leave nothing behind. That is so for 138 programs now, and the 25 others need HTTP or databases. In tests, native
   programs can also use the clock and the seeds of the VM. So each program runs in several random orders, and these are the same as well.
4. *Done.* HTTP and databases. *Test:* the tests of the real server, the client and SQLite, with native programs. An error in a
   request ends only that one and frees everything. Now 164 programs do the same. Two more only end because of `--budget`, which
   native programs do not have.
5. Processors of the ARM family with 64 bits, and macOS. *Test:* the same programs there. *Done* for ARM with Linux: all 165 programs do the
   same there, and so do random ones. The tests of the real server, the client and SQLite pass as well. All of this ran in an emulator,
   as I have no such computer. `tests/arm/run.sh` does it again. The assembly for macOS is there, but nobody has tried it yet: that needs a Mac.

Steps 2 to 5 are version 0.3. Step 4 needs [SQLite in real runs](databases.md#steps), which comes before it.

Left for later: Windows, phones and TVs, and the choice of another system than the
one that `cns` runs on. Programs without an operating system are [there now](language.md#programs-without-a-system), and [several cores](cores.md) are on their way. WebAssembly, which some TVs need, cannot change stacks by itself, so tasks need another way there.

## Not known yet

- Whether Clang gives the same results. Only GCC is installed on the computer where I tried this. Macs only have Clang.
- How fast native programs are on ARM. An emulator cannot tell.
- Whether short loops can count their rounds with less effort, for example several at a time.
- Where the library is for another system than the one that `cns` runs on. It has to be there for each of them, and is 12 MB.
- How much faster Strings could be. In `words`, each of them is an allocation of its own, as in the VM. I have not looked yet at what takes the
  most time there.
