# Language reference, version 0.1

Only what is implemented is described here.

## Programs

A program is one file of functions. It starts at `fn main()`, which takes no
parameters and returns nothing. Functions may be defined in any order.

## Types

| Type | Values |
|---|---|
| `Int` | 64-bit signed integers |
| `Float` | 64-bit IEEE 754 numbers |
| `Bool` | `true`, `false` |
| `String` | Immutable UTF-8 text |

Types are never converted implicitly. Use `to_float`, `to_int` (drops the
fraction) and `to_string`.

## Literals

- Int: `42`, `1_000`, `0xff`
- Float: `1.5`, `2.0e-3`
- String: `"text"`, on one line. Escapes: `\n \t \r \0 \" \\ \$`.
- `"${expression}"` inserts the text form of any value.

## Variables

```
let name = "x"        // cannot change
var count: Int = 0    // can change; the type is optional
count += 1
```

A name can be defined once per block. An inner block may reuse a name from an
outer one.

## Functions

```
fn area(width: Int, height: Int) -> Int {
    return width * height
}
```

Parameters cannot be changed. A function with a return type must return on
every path. Without one it returns nothing, and a call to it is not a value.

## Statements

- `if`, `else if`, `else`: conditions are `Bool`, without parentheses.
- `while condition { }`
- `for i in start..end { }`: Ints, end excluded, end evaluated once.
- `break`, `continue`, `return`

A statement ends at a line break; `;` separates statements on one line. An
expression continues on the next line if that line starts with a binary operator
other than `-`, or anywhere inside parentheses.

A computed value that is not used is an error, unless it comes from a call.

## Operators

From tightest to loosest:

| Operators | On |
|---|---|
| `-x` `!x` | numbers; `Bool` |
| `*` `/` `%` | two Ints or two Floats |
| `+` `-` | the same; `+` also joins Strings |
| `<` `<=` `>` `>=` | two Ints or two Floats |
| `==` `!=` | two values of one type |
| `&&` | Bool; the right side runs only if needed |
| <code>&#124;&#124;</code> | Bool; the right side runs only if needed |

Comparisons cannot be chained. Int division rounds toward zero, and `%` takes
the sign of the left side.

## Built-in functions

`print(value)`, `to_string(value)`, `to_int(Float)`, `to_float(Int)`

## Stopping

These stop the program and show the active calls:

| Code | Cause |
|---|---|
| R0001 | Int result out of range |
| R0002 | Int division by zero |
| R0003 | Too many nested calls |
| R0004 | `to_int` of a Float that does not fit |
| R0005 | String longer than 64 MiB |
| R0006 | Budget from `--budget` spent |
| R0007 | Output could not be written |

## Reserved words

`struct enum match trait impl import pub const mut take scope spawn actor unsafe`
are set aside for later. `async` and `await` are rejected on purpose; see
[decisions](decisions.md).
