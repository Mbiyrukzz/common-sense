# Language reference, version 0.1

Only what is implemented is described here.

## Programs

A program is one file of functions, structs and enums, in any order. It starts at
`fn main()`, which takes no parameters and returns nothing.

## Types

| Type | Values |
|---|---|
| `Int` | 64-bit signed integers |
| `Float` | 64-bit IEEE 754 numbers |
| `Bool` | `true`, `false` |
| `String` | Immutable UTF-8 text |

Types are never converted implicitly. Use `to_float`, `to_int` (drops the
fraction) and `to_string`.

## Structs

```
struct Address { city: String, zip: Int }

struct User {
    name: String
    address: Address
}

var user = User {
    name: "Alex"
    address: Address { city: "Mombasa", zip: 80100 }
}
user.address.city = "Nairobi"
```

Fields are separated by commas or line breaks. A struct value lists every field,
in any order. In the condition of `if`, `while` or `for` it needs parentheses.

Structs have no operators and no text form; use their fields.

## Enums

An enum is one of several variants. Each can come with values of its own.

```
enum Payment {
    Pending
    Paid(Float)
    Failed(String, Int)
}

let payment = Payment.Paid(9.5)
```

If no variant has values, `==` and `!=` work. Enums have no text form.

### match

```
match payment {
    Pending => wait()
    Paid(amount) => total += amount
    Failed(reason, _) => {
        print(reason)
        return
    }
}

let text = match payment {
    Paid(amount) => "paid ${amount}"
    _ => "not paid"
}
```

- Every variant must be handled. `_` handles all others.
- Arms are separated by commas or line breaks. An arm is an expression, one
  statement, or a block.
- Where a `match` gives a value, each arm gives one of the same type, or is a
  block that leaves with `return`, `break` or `continue`.
- A pattern names every value of its variant, or uses `_`. Patterns cannot be
  nested, and `match` works only on enums.

### Option and Result

These are built in, and their variants are written without the enum's name:

| Type | Variants | For |
|---|---|---|
| `Option<T>` | `Some(value)`, `None` | a value that may be missing |
| `Result<T, E>` | `Ok(value)`, `Err(error)` | something that may fail |

`value?` gives the value inside. If there is none, the function returns the
`None` or `Err` at once, so it must return an Option, or a Result with the same
error type.

`None`, `Ok` and `Err` need to know their full type from where they are used: a
declared variable, a parameter, a field or a return type.

A call that returns a Result cannot be used as a statement. Handle the Result,
or ignore it openly with `let _ = save()`.

## Limits of types

A struct has at least one field and an enum at least one variant. No type can
contain itself, not even through an Option. A type holds at most 256 values,
counting everything inside it and every variant, and nests at most 32 levels.

## Ownership

Every struct has one owner, and so has every enum with a struct somewhere inside,
such as `Option<User>`. Storing it in another variable or field, returning
it, or passing it to a `take` parameter moves it, and the old variable can no
longer be used:

```
let a = user
print(user.name)   // error: `user` was moved
```

- `copy(value)` makes an independent copy, and leaves the original in place.
- Moving one field leaves the other fields usable.
- Assigning a moved variable or field makes it usable again.
- The compiler follows every path, so moving in only one branch, or in a loop,
  is caught too.

Everything else is never moved. It is copied when used.

A name for a struct in a `match` pattern refers to that part of the matched
value:

```
match maybe_user {
    Some(user) => print(user.name)   // only looks; maybe_user is still whole
    None => { }
}
```

Moving `user` takes it out of `maybe_user`. Changing `maybe_user` ends `user`,
which can then no longer be used. The name itself cannot be changed; take the
value out first with `var mine = user`.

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

The type of a parameter says what the function may do with it:

| Parameter | The function | Call |
|---|---|---|
| `user: User` | reads it | `show(user)` |
| `user: mut User` | changes the caller's variable | `rename(mut user)` |
| `user: take User` | becomes the owner | `save(user)` |

The caller writes `mut` as well, so a call shows what it may change. The argument
must be a `var`, a `mut` parameter, or a field of one. A struct that a function
only reads or changes still belongs to the caller, so it cannot be moved or
returned; `copy` it instead.

A place passed as `mut` cannot be passed again in the same call, except as a
plain value such as an Int field. Arguments and operands are evaluated from left
to right, so in `n + next(mut n)` the first `n` is the value before the call.

A function with a return type must return on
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
| `value.field` `value?` | structs; Option and Result |
| `-x` `!x` | numbers; `Bool` |
| `*` `/` `%` | two Ints or two Floats |
| `+` `-` | the same; `+` also joins Strings |
| `<` `<=` `>` `>=` | two Ints or two Floats |
| `==` `!=` | two values of one type, except structs and enums with values |
| `&&` | Bool; the right side runs only if needed |
| <code>&#124;&#124;</code> | Bool; the right side runs only if needed |

Comparisons cannot be chained. Int division rounds toward zero, and `%` takes
the sign of the left side.

## Built-in functions

`print(value)`, `to_string(value)`, `to_int(Float)`, `to_float(Int)`,
`copy(value)`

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

`trait impl import pub const scope spawn actor unsafe` are set aside for later.
`async` and `await` are rejected on purpose; see [decisions](decisions.md).
