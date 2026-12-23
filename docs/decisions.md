# Design decisions

## Made

**No `async` or `await`.** Any function may wait, and only its own task pauses.
CSVM keeps calls in its own memory, not on the native stack, so it can set a task
aside at any point. Functions therefore never split into two kinds.

**References are not values.** They cannot be stored in structs or returned.
Parameters are read-only by default, or marked `mut` or `take`. This removes
lifetime annotations. Shared data uses an explicit `Shared<T>` or ids.
*Status: implemented, except `Shared<T>`.*

**Structs, lists and maps move; plain values copy.** Copying them can be expensive,
so it is written out as `copy(x)`. Strings never change and share their text, so copying
one is cheap.

**`mut` is written at the call, `take` is not.** Forgetting that a call changes
a variable goes unnoticed. Forgetting that it takes one is a compile error as
soon as it matters.

**Structs live in registers.** No allocation and nothing to free. The cost is
that passing a struct copies each of its values, hence the limit of 256.

**One tool, `cns`.** `csc` is the C# compiler, and CSP usually means Content
Security Policy.

**Int overflow stops the program.** Silent wrap-around corrupts data.

**No implicit conversions.** Mixing Int and Float is an error with a suggested fix.

**All bytecode is verified, including our own.** A compiler bug then shows up as
a rejected module instead of undefined behaviour.

**No `unsafe` in the implementation.** To be reconsidered only with measurements.

**Enums move only if something inside does.** A status or an `Option<Int>` would be
tedious to use if every read took it away.

**Patterns name parts of the value; they do not take them out.** What happens
to the name decides: looking at it changes nothing, and giving it away moves it.
So `match` needs no separate forms for borrowing and taking.

**A Result cannot be ignored by accident.** That makes `let _ =` the visible
sign that an error does not matter.

**`list[i]` stops the program, `list.get(i)` gives an Option.** The first is for
when a missing element is a bug, the second for when it is expected. The same goes
for maps.

**Methods that change a List or Map are not marked at the call.** Their names say
so, and there are only four: `push`, `insert`, `pop` and `remove`. Whether methods written in Common Sense need a mark is still open.

**Maps keep the order in which entries were added.** A program then does the same
thing on every run, which replaying failures depends on.

**A loop goes over the List or Map as it was at the start.** Changing it inside the
loop is safe and has one meaning. It costs a copy only if it happens.

**Lists and maps count references.** Values cannot contain themselves, so there is
nothing that only a garbage collector could free, and no pauses.

**All memory for strings, lists and maps is metered.** A program that uses too much
is stopped, instead of taking the machine down.

**Generic code is compiled once for each set of types.** Values live in registers
according to their type, so shared code would need every value to be boxed. The
price is more bytecode.

**Generic code is checked once, as written.** Mistakes show up in the function,
not in its callers, and changing a function's body cannot break them. This is why
what a type must be able to do has to be written down.

**Four constraints, built in.** `Equal`, `Key`, `Number` and `Text` cover what the
operators do. Constraints defined in programs wait for methods, since `trait` needs
both.

**Types are not written in calls.** `first<Int>(items)` would be ambiguous with two
comparisons, and a declared variable says the same.

## Next, in order

1. Modules and `common.toml`.
2. Methods, and text forms for structs and enums.
3. Untyped registers in the VM: keep numbers as plain 64-bit words and strings in
   a separate register file. Verification already proves the types, so the
   checks on every access can go without any `unsafe`.
4. Tasks: `scope`, `spawn`, channels, deadlines. The scheduler takes a seed, the
   clock and network can be simulated, and any failure can be replayed.
5. Effects (`net`, `fs`), inferred per function and enforced per package.
6. HTTP and databases.

A JIT comes after these, using Cranelift.
