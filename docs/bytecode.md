# CSBC and CSVM, version 1

The instruction set is defined in one table in
`crates/cns-bytecode/src/instr.rs`. This document covers what the table does not.

## Model

- Each function has up to 4096 typed registers. A register's type never changes.
- The first registers hold the arguments.
- `Call` and `Format` name a range of the function's argument list, so arguments
  can come from any registers without being moved first.
- Each call has its own registers, which are released when it returns.

## File format

Little-endian. Lists and strings start with a u32 length.

| Field | Content |
|---|---|
| magic | `CSBC` |
| version | u16 |
| source name | string |
| constants | list of: tag byte (0 Int, 1 Float, 2 String), then the value |
| functions | list, see below |
| entry | u16 function index |

A function is its name, parameter count (u16), return type, register types,
argument list (u16 registers), instructions (opcode byte, then operands) and
debug positions (u32 line, u32 column; one per instruction or none at all).

Type bytes: 0 nothing, 1 Int, 2 Float, 3 Bool, 4 String.

A `cns` build reads only its own format version.

## Verification

The VM accepts only a `VerifiedModule`, which only the verifier can create. It
trusts nothing in the file, and checks that:

- every register, constant, function, argument range and jump target exists;
- every instruction gets operands of the right types;
- no register is read before it is written, on any path;
- execution cannot run past the end of a function;
- every call matches the signature of the function it calls;
- the entry function takes and returns nothing.

`cns` verifies code it has just compiled as well.

Verified code can still overflow, divide by zero, or run forever. Those are
handled while running, by traps and limits.

## Limits

An embedder can set the number of nested calls, total registers, string length
and a budget. The budget counts calls and backward jumps. Code cannot repeat
without one of those, so it bounds running time.
