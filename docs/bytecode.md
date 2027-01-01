# CSBC and CSVM, version 25

The instruction set is defined in one table in
`crates/cns-bytecode/src/instr.rs`. This document covers what the table does not.

## Model

- Each function has up to 4096 typed registers. A register's type never changes.
- There are two files of registers, each numbered from 0. Words, `r0` and up, hold
  an Int, Float or Bool as 64 plain bits. Objects, `o0` and up, refer to a String, Bytes, a
  List or a Map in memory. An instruction works on one file or the other, so the VM
  never has to find out what a register holds, and overwriting a word frees
  nothing.
- The first registers of each file hold the arguments.
- `Call`, `Return` and `Format` name ranges of the function's argument list, so
  values can come from any registers without being moved first. Words come before
  objects there, except for `Format`, which needs them in the order of the text.
- A function can hand back several values. `Call` says which registers get them.
- There are no struct or enum values. The compiler gives each value in a struct
  its own register, so making or passing one allocates nothing.
- An enum is an Int register for the variant, counted from 0, and registers for
  the values. Variants share registers of the same type. Those that a variant
  does not use are filled with zeros or empty strings, because no register may
  be read before it is written.
- A `mut` parameter is passed in, and its final value is handed back. The caller
  stores it in the same registers. Nothing else can reach the variable during the
  call, so this cannot be told apart from changing it directly.
- The type of a List or Map is an index into the module's list of collection types.
  An element that is a struct or enum consists of several values, its parts. The
  words of all elements are stored in one piece and the objects in another, so a
  list of numbers is a plain array.
- An Array is a List here. The compiler knows how many elements it has, and `Fill` makes one of elements that are all the same.
- A List can also be a constant, as an Array in the source is. Its elements are in the file, or only one that all of them are the same as. The VM makes it once, when the program starts, and
  `LoadObject` shares it. It can have Strings and other Lists in it, which are constants that come before it.
- Instructions that pass or store a collection move it: the register counts as
  never written afterwards. `Share` shares it instead. A shared collection is copied
  when it is changed, so programs cannot tell. The compiler clears registers it is
  done with, as one that is left behind would cause such a copy.
- To change a list inside another one, it is taken out, changed, and put back.
- Each call has its own registers, which are released when it returns.
- `Spawn` is a `Call` in a new task, with registers and a list of calls of its own. It gives a Task: an
  object, whose type is in the list of collection types and says what the task will give. `Wait` moves that object, and
  writes the results.
- A task belongs to the innermost scope that is open in the task that started it. `OpenScope` opens one. `JoinScope`
  waits for all tasks in it and closes it, and `CancelScope` ends them and closes it. A task that ends has none open,
  so tasks form a tree.
- `OpenLimited` opens a scope with a limit, and `Spawn` waits while it is full. Only the task that opened a scope starts
  tasks in it, so when one of them ends, there is room for the next one until that task has its turn.
- `Cancel` ends one task. `Sleep` waits for a number of microseconds. `WaitAtMost` waits for a task or for a number of
  microseconds, and says in a Bool which it was. The task stays in its register, so that `Wait` or `Cancel` can follow.
- A task that waits for some time has an alarm. The VM looks at the clock at the end of each turn, if there are any
  alarms. If no task can run, it asks whoever runs it to wait until the next one is due. With a `SimulatedClock`, that
  moves the clock and takes no time.
- A Channel is an object that holds values and a queue of the tasks that wait for it. Sharing it gives the same channel,
  as it is never copied. `NewChannel` makes one, `Send` moves values into it, `Receive` gives an Option as described
  above, and `Close` closes it. At any time, either senders or receivers wait for a Channel, never both.
- A value goes directly to the task that has waited longest: `Send` writes it into the registers of a receiver, and
  `Receive` moves the value of a waiting sender into the channel. If the task were only woken to look for
  itself, it could be stopped before its turn. Then the others would go on waiting, with a value there for them.
- The VM works on the registers of one task, and swaps them when its turn is over. An instruction
  that has to wait does nothing, and runs again when the wait is over. `Send` and `Receive` do not run again if
  another task has done their work. A turn has 1,000 units of the budget, and ends at the check for the budget.
  So programs without tasks do not pay for them. The instructions for channels and the functions for files and the network take
  one unit each, so that a random order can also change tasks there.
- With a seed, the next task is a random one, and so is the length of its turn: 1, 2, 4 or up to 1,024 units. In half of
  the seeds, all turns have one unit. Mistakes that need tasks to change places at every step would be very rare otherwise.
- [Small numbers](language.md#small-numbers) are Ints and Floats here. A small whole number has the value that it stands for, and a UInt64 the same bits as an Int. A
  Float32 is a Float that is rounded after each step. So nothing else has to know about them, such as Lists.
- `Calc` calculates with small whole numbers and with bits, and `Convert` changes numbers into other ones. One byte of each says what to do, and for which type. All that
  they do is in `crates/cns-bytecode/src/whole.rs`, and the compiler uses the same code for constants. Int has faster instructions of its own for what it does most.
- A struct with a [`Layout`](language.md#layout) is like any other one here. `Unpack` reads one number from Bytes, with a letter that says which: `H` is a UInt16, as in Python's `struct`.
  For the other way, all numbers go into a List, and `PackNumbers` makes Bytes of them. It gets a text with all letters, such as `HHI512B`. Native programs read each number
  directly, after they have looked once whether all of it is there.
- `Sort` sorts a List of Ints as UInt64 if it is told so. Nothing else looks at numbers without knowing their type.
- `Fail` stops the program, and names a constant with the text of the condition that is false.
- `Stop` does this for `?` in a test. The constant has the text of what gives no value, and a register has a String that says what it
  gives instead. Only tests have this instruction, and they are never in a `.csbc` file. The VM starts them with
  `run_from`, which can start at any function that takes nothing and gives nothing. That also says whether there was more
  than one task. If not, and if no database has used the seed, all other seeds would do the same.
- Only the seed decides who is next. Nothing in the VM depends on time or on addresses in memory,
  so a run with the same seed, clock, files and program is the same. With `--faults`, the seed also decides which requests go
  wrong, in `faults.rs`. The VM itself knows nothing of that: only `SimulatedNetwork` does. For databases, this is
  `DatabasesWithFaults` in `database_faults.rs`, which is between the VM and the real `Databases`. The VM only asks it when something
  comes late (`next_event`), and tells it when the clock is there (`go_on`).
- Everything outside of the VM is behind `Host`: where the program prints, the clock, the seed, a `Disk` with the
  files, and a `Network`. `cns` has two of the disks: one for the files of the computer, and one that keeps changes in
  memory. There are also two networks. `SimulatedNetwork` consists of the servers of the program. The real one has a thread for
  services in `crates/cns-system/src/server.rs`, which gives whole requests to the VM and gets whole responses, and one for
  sending in `client.rs`. In a native program, there can be several for services.
- Databases are behind `Host` too, as `Databases`. The VM only hands over queries, as texts with values between them, and
  makes objects out of the rows. SQLite is in `crates/cns-system/src/sqlite.rs`, and `sql.rs` there knows how each kind of
  database wants to get a query.
- A Link is an object that stands for an open database or a transaction. It has no parts, and copying it gives the same one. When the
  last reference is gone, `Host` is told to close it, which undoes a transaction without a `commit`. A `sql.Database` is a struct with
  a Link, and so is a `sql.Transaction`. That the second one cannot be copied is up to the compiler.
- In a simulated run, a call to a database waits for a millisecond, and runs the query at the end of it. In both kinds of runs, the
  instructions of SQLite count for the budget, in steps of 1,000.
- In a real run, a call only gets a number, `Refused::Later`, and its task waits. `real_databases.rs` has a few threads for each file that
  is open. When one of them is done, the VM hears of it like of something from the network, and `Databases::poll` gives it the
  answer. If the task was stopped in the meantime, the VM forgets the call, which stops the query and undoes its transaction. After 10
  seconds, the VM can take a call back that has not started yet. Whoever is first, the thread or the VM, decides whether it happens.
- What a task waits for outside of the VM, who gets which request, and when somebody gives up is decided in `requests.rs`. Native programs use the same
  code. It does not know how objects are kept, only how to count their memory.
- The input is behind `Host` as `Input`. In a real run, a thread reads it in pieces, and only if a task wants a line. When a piece is there, the VM hears of it
  like of something from the network. A line belongs to the first task in the queue in `requests.rs`.
- If `main` has a result, `derive.rs` in `cns-syntax` adds a function `%main` that calls it, and the program starts there. Its last call is `Exit` or `ExitWithError`,
  which only leave a note for `Host`. Functions whose name starts with `%` are not in any report.
- When all tasks wait and one of them needs the network, the VM waits there. Otherwise it waits with the clock. After
  each turn it looks whether something has arrived.
- Functions for strings, Bytes, decimals, dates, times, JSON, files, HTTP and databases are part of the VM, and
  called with `Native`. The table in `crates/cns-bytecode/src/native.rs` lists them with their signatures. A new
  one needs an entry there, but no new instruction. Unlike `Call`, `Native` leaves its
  arguments where they are. A result that may be missing is an Option as described
  above: 0 and the value, or 1 and a zero.
- Bytes are an object that never changes, like a String, and are shared like one. `==` and the instructions for Lists and Maps work on them as on a
  String. All the rest is done by native functions, also `bytes[i]`. In a native program, both look the same in memory, so `to_bytes` only gives the text another type.
- A function in C is a function here too, with the name that it has there. All it does is to call `InC` with its name as a String, which stops the program: the VM has no `unsafe` code, so it cannot call C. A native program
  has the real call in this place. `InGodot` is the same for each call to Godot.
- Raw memory is simulated in `memory.rs`. A Pointer is an Int with its address, and `LoadWhole`, `StoreFloat` and the like read and write one number each, of which the type is the letter that `Number` has for it. A
  struct or an Array becomes several of these. The VM knows each part that was allocated, and for each of its bytes whether somebody has written it. Addresses start at 2^40, there are 2 MiB without an owner between
  two parts, and none is ever used again. So whatever is wrong with one is noticed, and it is the same in each run.
- Interrupts and ports are in `devices.rs`. The first `NextAccess` of a task makes it the device. It waits there, and gets the next turn as soon as another task uses a port, which gets its answer in the turn after that and keeps
  what was left of its own. So nobody else is in between. Without that, `NextAccess` comes back at the next moment, which the seed decides, and `RaiseLine` sends the interrupt. As with the input, `requests.rs` knows who waits for which line.
  Native programs use that too, and the lines there are real.
- If the program has `std/bare`, `print` is a call of the function `show` in there. It asks `GetPrinter` for the number of the function that the program has named, and otherwise uses `Print`.
- The functions for files give a Result: 0 and the value, or 1 and a FileError. That is an enum with the variants not
  found, not allowed, not text, and failed, which has a String.
- The functions for the network belong to the task that calls them. `NextRequest` and `Exchange` wait like `Receive`, and
  run again when there is something. A server, a request that is being answered, and one that was sent end with their task.
- From `TakeRequest` until `GiveResponse`, a task answers a request. If it, or a task that it led to, has an error, the VM
  cancels it and gives the response 500, as long as `Host::failed` is there to be told. The budget, the output, and
  tasks that all wait concern everybody, so these errors always stop the program.
- What a program sends is copied, and counts as memory until the answer is there or its task is gone. What arrives consists of
  objects of the program from the start.
- A request or response has its body twice: as a String and as Bytes, and one of them is empty. If what arrives is valid UTF-8, it is the String. When sending, the
  Bytes only count if the String is empty.
- A Decimal is two Ints: the upper and lower half of `digits * 64 + places`, where `digits` is the
  number without its point. Any two Ints can be used as one. Those that stand for no
  Decimal count as 0. Arithmetic with Decimals is done by native functions.
- Dates, times and durations are Ints: days, or microseconds, since the start of 1970 in UTC, and
  microseconds. A number that is out of range for a Date or Time counts as 0. The VM
  gets the time from whoever runs it.
- A Json is an enum with the variants null, Bool, Decimal, String, List and Map, so it takes up seven
  registers: `Int`, `Bool`, `Int`, `Int`, `Str`, a List and a Map. The elements of both
  collections have these same parts. The verifier checks that for functions that take or
  give one.
- The VM knows nothing of `sql"..."`. An `Sql` is a struct with a List of texts and one of values, and the functions that put
  it together are in `crates/cns-syntax/std/sql.cns`. A value there consists of three words and two objects: its kind, an Int, a Float,
  a text and Bytes, of which one is used.

## File format

Little-endian. Lists and strings start with a u32 length.

| Field | Content |
|---|---|
| magic | `CSBC` |
| version | u16 |
| source files | list of names |
| collection types | list of: tag byte (0 List, 1 Map, 2 Task, 3 Channel, 4 Link), key types for a Map, part types |
| constants | list of: tag byte (0 Int, 1 Float, 2 String, 3 List), then the value. For a List, that is its type (u16), the number of elements (u32), and two lists: the words (8 bytes each) and the objects (u32 indices of constants) |
| functions | list, see below |
| entry | u16 function index |

A function is its name, source file (u32 index), number of parameters (u16 words,
u16 objects), result types, register types, argument list (registers),
instructions (opcode byte, then operands) and debug positions (u32 line, u32
column; one per instruction or none at all).

Part, result and register types are two lists each: those of the words, then those
of the objects. A register is a u16, with the highest bit set for an object.

Type bytes: 1 Int, 2 Float, 3 Bool, 4 String, 5 collection, followed by its
index (u16), 6 Bytes.

A `cns` build reads only its own format version.

## Verification

The VM accepts only a `VerifiedModule`, which only the verifier can create. It
trusts nothing in the file, and checks that:

- every register, constant, function, source file, argument range and jump target
  exists;
- every instruction gets operands of the right types, in the right file;
- no register is read before it is written, or after a collection was moved out of
  it, on any path;
- a List that is a constant has values that fit its type, and only objects that come before it;
- no collection is stored in itself, so counting references is enough to free it. A Channel can be changed
  by all who share it, so its type may not lead back to itself;
- execution cannot run past the end of a function;
- every call matches the signature of the function it calls, also for `Native` and `Spawn`;
- on every path, a function starts tasks only in a scope that it opened, and closes its scopes before it returns;
- the entry function takes and returns nothing.

`cns` verifies code it has just compiled as well.

The VM relies on this. A word does not say whether it is an Int, a Float or a Bool,
so a mistake in the verifier could make a program calculate with the wrong thing.
It could not corrupt memory, as the VM has no `unsafe` code. To find such mistakes,
builds with debug assertions, which the tests use, do keep the type of each word and
stop if it is wrong.

Verified code can still overflow, divide by zero, or run forever. Those are
handled while running, by traps and limits.

## Limits

An embedder can set the number of nested calls, total registers, tasks, string length,
memory and a budget. They count for all tasks together. Memory counts everything in strings, lists, maps and channels, and is
checked before it is allocated. The budget counts calls, backward jumps, and uses of channels and files. Code
cannot repeat without one of those, and what one instruction does is limited by the
memory, so together they bound running time. Sorting is the exception, as many elements
can share one long string. The budget therefore counts its comparisons too, by estimate.
