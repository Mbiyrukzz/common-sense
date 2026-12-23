# Design decisions

## Made

**No `async` or `await`.** Any function may wait, and only its own task pauses.
CSVM keeps calls in its own memory, not on the native stack, so it can set a task
aside at any point. Functions therefore never split into two kinds.

**References are not values.** They cannot be stored in structs or returned.
Parameters are read-only by default, or marked `mut` or `take`. This removes
lifetime annotations. Shared data uses an explicit `Shared<T>` or ids.
*Status: decided. In 0.1 every type is immutable or copied, so it has no effect
yet.*

**One tool, `cns`.** `csc` is the C# compiler, and CSP usually means Content
Security Policy.

**Int overflow stops the program.** Silent wrap-around corrupts data.

**No implicit conversions.** Mixing Int and Float is an error with a suggested fix.

**All bytecode is verified, including our own.** A compiler bug then shows up as
a rejected module instead of undefined behaviour.

**No `unsafe` in the implementation.** To be reconsidered only with measurements.

## Next, in order

1. Structs, with `mut` and `take` parameters and ownership checks.
2. Enums, `match`, `Option` and `Result` with `?`.
3. `List` and `Map`, then generics.
4. Modules and `common.toml`.
5. Untyped registers in the VM: keep numbers as plain 64-bit words and strings in
   a separate register file. Verification already proves the types, so the
   checks on every access can go without any `unsafe`.
6. Tasks: `scope`, `spawn`, channels, deadlines. The scheduler takes a seed, the
   clock and network can be simulated, and any failure can be replayed.
7. Effects (`net`, `fs`), inferred per function and enforced per package.
8. HTTP and databases.

A JIT comes after these, using Cranelift.
