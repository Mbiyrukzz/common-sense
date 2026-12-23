# Design decisions

## Made

**No `async` or `await`.** Any function may wait, and only its own task pauses.
CSVM keeps calls in its own memory, not on the native stack, so it can set a task
aside at any point. Functions therefore never split into two kinds.

**References are not values.** They cannot be stored in structs or returned.
Parameters are read-only by default, or marked `mut` or `take`. This removes
lifetime annotations. Shared data uses an explicit `Shared<T>` or ids.
*Status: implemented for structs, except `Shared<T>`.*

**Structs move; plain values copy.** Copying a struct can be expensive, so it is
written out as `copy(x)`. Strings never change and share their text, so copying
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

**Enums move only if a struct is inside.** A status or an `Option<Int>` would be
tedious to use if every read took it away.

**Patterns name parts of the value; they do not take them out.** What happens
to the name decides: looking at it changes nothing, and giving it away moves it.
So `match` needs no separate forms for borrowing and taking.

**A Result cannot be ignored by accident.** That makes `let _ =` the visible
sign that an error does not matter.

## Next, in order

1. `List` and `Map`, then generics. These bring the first heap values, and with
   them types that contain themselves.
2. Modules and `common.toml`.
3. Methods, and text forms for structs and enums.
4. Untyped registers in the VM: keep numbers as plain 64-bit words and strings in
   a separate register file. Verification already proves the types, so the
   checks on every access can go without any `unsafe`.
5. Tasks: `scope`, `spawn`, channels, deadlines. The scheduler takes a seed, the
   clock and network can be simulated, and any failure can be replayed.
6. Effects (`net`, `fs`), inferred per function and enforced per package.
7. HTTP and databases.

A JIT comes after these, using Cranelift.
