# Language reference, version 0.1

Only what is implemented is described here.

## Programs

A program consists of functions, structs, enums and [traits](#traits), in any order. It starts at
`fn main()`, which takes no parameters. It can be one file, or
be spread over several [modules](#modules).

`main` returns nothing, or a [`Result`](#option-and-result) that says how the program ends:

```
fn main() -> Result<Int, FileError> {
    let args = Env.args()
    if args.len() != 2 {
        print("use it like this: site pages out")
        return Ok(2)
    }
    File.make_folder(args[1])?
    return Ok(0)
}
```

- `Ok` has the exit code, which other programs and scripts see: 0 is a success, and anything up to 255 is not. With another number, the program
  [stops](#stopping) with R0025.
- For an `Err`, the program shows `error: ` and the text of the error where errors go, and the exit code is 1. So the type of the error needs a [text form](#text-forms).
- Without a result, the exit code is 0. If something stops the program, it is always 3.

`examples/site` is such a program. How it gets its [arguments](#arguments) and reads [input](#input) is described below.

## Types

| Type | Values |
|---|---|
| `Int` | 64-bit signed integers |
| `Float` | 64-bit IEEE 754 numbers, see [Calculating with Float](#calculating-with-float) |
| `UInt8`, `Float32` and others | numbers with fewer bits, see [Small numbers](#small-numbers) |
| `Decimal` | exact decimal numbers, see [Decimals](#decimals) |
| `Date` `Time` `Duration` | see [Dates and times](#dates-and-times) |
| `Json` | any JSON value, see [JSON](#json) |
| `Sql` | a query for a database, see [Databases](#databases) |
| `Bool` | `true`, `false` |
| `FileError` | why a file cannot be used, see [Files](#files) |
| `String` | Immutable UTF-8 text, see [Strings](#strings) |
| `Bytes` | what is in a file, whatever it is, see [Bytes](#bytes) |
| `Vector2` `Vector3` `Vector4` | two, three or four Floats, see [Vectors](#vectors) |

Types are never converted implicitly. Use `to_float`, `to_int` (drops the
fraction), `to_decimal` and `to_string`.

## Calculating with Float

| Method | Gives |
|---|---|
| `abs()` | the number without its sign |
| `min(other)` `max(other)` | the smaller and the larger one of both. `x.max(0.0).min(1.0)` is never below 0 or above 1 |
| `floor()` `ceil()` `round()` | a whole number, which is still a Float: the next one below, the next one above, and the nearest. In the middle, `round` goes away from 0: `2.5.round()` is `3.0` |
| `sqrt()` | the square root |
| `pow(y)` | the number to the power of `y` |
| `exp()` `ln()` | e to the power of the number, and the natural logarithm |
| `sin()` `cos()` `tan()` | sine, cosine and tangent of an angle |
| `asin()` `acos()` `atan()` | the angle with this sine, cosine or tangent |
| `y.atan2(x)` | the angle of the point at x and y, in the whole circle |
| `to_bits()` | its 64 bits as a UInt64, as files and other programs have them. `Float.from_bits(n)` is the other way |

Angles are in radians, and `Float.PI` is half a circle. So 90 degrees are `90.0 * Float.PI / 180.0`.

- **They give the same everywhere,** in every digit: with `cns run`, in tests, in [constants](#constants), and as a native program on each system. What other languages use for this differs from system to system.
- Down to `sqrt`, all are as exact as a Float can be. Of the others, the last of about 16 digits can be one too high or too low.
- All NaN give the same `to_bits()`, which is `0x7ff8000000000000`, as processors differ in which one they make.
- Where there is no result, it is NaN, as for `(-1.0).sqrt()`. `min` and `max` also give NaN if one of both is.
- Other numbers become a Float first: `to_float(n).sqrt()`.

## Vectors

A position, a direction or a speed has two or three numbers that belong together. `Vector2`, `Vector3` and `Vector4` are two, three and four Floats with the names `x`, `y`, `z` and `w`. They need no import:

```
let wind = Vector3 { x: 0.5, y: 0.0, z: 0.0 }
var at = Vector3.new(1.0, 2.0, 3.0) + wind * 2.0
at.y += 1.0
at -= wind
print(at)                                // (1.5, 3.0, 3.0)
print(at.distance_to(wind) < 5.0)        // true
```

| Operators | Calculate |
|---|---|
| `a + b` `a - b` `a * b` `a / b` | each number with the one at the same place. Both have to be of the same type |
| `a * 2.0` `2.0 * a` `a / 2.0` | each number with this Float |
| `-a` | the opposite direction |
| `a == b` `a != b` | whether all numbers are the same |

| Function | Gives |
|---|---|
| `Vector3.new(x, y, z)` | the same as `Vector3 { x: x, y: y, z: z }` |
| `length()` `length_squared()` | how long it is, and the square of that. The second one is faster, and enough to find the shortest one |
| `distance_to(other)` | how far it is from one position to another |
| `normalized()` | the same direction with the length 1. If all numbers are 0, it stays as it is |
| `dot(other)` | above 0 if both point to the same side, 0 at a right angle, and below 0 otherwise |
| `cross(other)` | for two of the type Vector3, one at a right angle to both. For a Vector2, a Float: above 0 if `other` is to the left, as seen with y up |
| `lerp(to, weight)` | what is between both: with `0.0` the first one, with `1.0` the second one |
| `rotated(axis, angle)` | for a Vector3, turned around an axis with the length 1. For a Vector2, `rotated(angle)` |
| `angle_to(other)` | the angle between both directions. For a Vector2, it is below 0 if `other` is to the right, as seen with y up |
| `angle()` | only for a Vector2: its angle, from x to y |

- They are structs that are [`Plain`](#plain-structs). So they are copied, and can be in all others that are. As they have Floats in them, they cannot be the key of a Map.
- Their text form is `(1.0, 2.0, 3.0)`. In [JSON](#json-from-structs-and-back) they are `{"x":1.0,"y":2.0,"z":3.0}`, and they have a [`Layout`](#layout).
- A file can have a type of its own with the same name. Then the name means that one there.
- No other struct has `+` and the like. If each type could say what it does, nobody would know what `a + b` is without looking it up.

## Decimals

For money, and anything else where `0.1 + 0.2` has to be `0.3`:

```
let price = 19.90d
let total = price * to_decimal(3)        // 59.70
let tax = (total * 0.16d).round(2)       // 9.55
print(total + tax)                       // 69.25
```

A literal ends with `d`. A Decimal has up to 34 digits, and all of them can be behind the point.

- `+`, `-` and `*` are exact as long as the result has at most 34 digits, and so is `/` if
  there is an exact result, as for `10d / 4d`. Otherwise the result is rounded to
  the digits that fit, like `1d / 3d`. If even those before the point do not fit, the
  program stops.
- Zeros at the end are kept: `19.90d` prints as `19.90`, and `1.5d + 1.50d` as `3.00`. They make no
  difference to `==`, `<` and the like.
- A Decimal cannot be the key of a Map.

| Method | Gives |
|---|---|
| `round(places)` | the nearest number with this many digits behind the point; `0.125d.round(2)` is `0.13` |
| `round_even(places)` | the same, but in the middle the one that ends with an even digit: `0.12` |
| `round_down(places)` | what is left if the other digits are cut off |

The result always has exactly that many digits, so `5d.round(2)` is `5.00`.

There is no conversion from Float, as its digits are not exact to begin with. If need be,
`to_string(x).parse_decimal()` takes the digits that `print` shows.

## Dates and times

```
let due = Date.new(2026, 12, 24).add_months(1)
print(due)                                    // 2027-01-24
print(Time.now().date().days_until(due))

let expires = Time.now() + Duration.minutes(15)
if Time.now() > expires { print("too late") }

match "2026-12-24T09:30:00+03:00".parse_time() {
    Some(time) => print(time)                 // 2026-12-24T06:30:00Z
    None => print("not a time")
}
```

| Type | Is | Made with |
|---|---|---|
| `Date` | a day in the calendar | `Date.new(year, month, day)` |
| `Time` | a moment, to the microsecond | `Time.now()` `Time.from_unix(seconds)` |
| `Duration` | how long something takes | `Duration.days(n)` `hours` `minutes` `seconds` `milliseconds` `microseconds` |

- Everything is in UTC. There are no time zones yet, only offsets in text that is read.
- The years go from 1 to 9999. A result outside of them stops the program.
- `Date.new` stops the program if there is no such day. Read what comes from outside with
  `parse_date`, which gives an Option.

| Method of a Date | Gives |
|---|---|
| `year()` `month()` `day()` | an Int |
| `weekday()` | 1 for Monday up to 7 for Sunday |
| `add_days(n)` `add_months(n)` `add_years(n)` | another Date; `n` can be negative. If the month has no such day, its last one: January 31 and a month is February 28 or 29 |
| `days_until(other)` | an Int, negative if the other Date is earlier |
| `start()` | the Time at which the day starts |

| Method of a Time | Gives |
|---|---|
| `date()` | the Date |
| `hour()` `minute()` `second()` `microsecond()` | an Int, only for that part |
| `to_unix()` | whole seconds since the start of 1970 |

A Duration has `in_days()`, `in_hours()`, `in_minutes()`, `in_seconds()`, `in_milliseconds()` and
`in_microseconds()`. They give all of it as an Int and drop the fraction, so 90 minutes are 1 in
hours. A day is always 24 hours.

| Arithmetic | Gives |
|---|---|
| `time + duration` `time - duration` | Time |
| `time - time` | Duration |
| `duration + duration` `duration - duration` `-duration` | Duration |
| `duration * int` `duration / int` | Duration |

The text of a Date is like `2026-12-24`, that of a Time like `2026-12-24T09:30:00Z` or
`2026-12-24T09:30:00.250Z`, and that of a Duration like `1h 30m` or `-2.5s`. `parse_time` takes what
[RFC 3339](https://www.rfc-editor.org/rfc/rfc3339) describes, except for leap seconds. An offset or
`Z` has to be there, or it would not be clear which moment is meant.

`cns run --now 2026-12-24T09:30:00Z` sets the clock to that time, to repeat a run. It then only moves when the
program [waits](#time-limits).

## Strings

```
let line = " port = 8080 "
let parts = line.split("=")
print(parts[0].trim())               // port

match parts[1].trim().parse_int() {
    Some(port) => print(port + 1)    // 8081
    None => print("not a number")
}
```

| Method | Gives |
|---|---|
| `len()` | number of characters |
| `contains(part)` `starts_with(part)` `ends_with(part)` | a Bool |
| `find(part)` | `Some(position)` of the first `part`, or `None` |
| `slice(start, end)` | the characters from `start` up to `end`, which is left out |
| `split(separator)` | a List of what is between the separators |
| `chars()` | a List with a String for each character |
| `trim()` | the text without white space at both ends |
| `to_upper()` `to_lower()` | the text in capitals, or without them |
| `replace(part, other)` | the text with `other` in place of every `part` |
| `parse_int()` `parse_float()` `parse_decimal()` | `Some(number)`, or `None` if the text is anything else |
| `parse_date()` `parse_time()` | the same for [dates and times](#dates-and-times) |
| `parse_json()` | `Ok(json)`, or `Err(message)` if the text is no [JSON](#json) |

A String never changes, so these all give a new value. To put many Strings together, collect
them in a List and use [`join`](#lists).

- Positions count characters from 0. A character is a Unicode code point, so some
  emoji and accented letters count as several.
- `slice` stops the program if there are no such positions, or if `end` comes before `start`.
- Every String contains the empty one, but `split` and `replace` stop the program if
  asked to look for it.
- `parse_int` takes digits, with a `-` in front if needed. `parse_decimal` also takes a fraction,
  and `parse_float` an exponent as well, as in `-1.5e3`. None of them takes white space, so
  `trim` first. A number that does not fit gives `None`.
- `<`, `<=`, `>` and `>=` compare the first character that differs, by its Unicode number. So
  `"Z" < "a"`, and `"10" < "9"`.

## Bytes

`Bytes` is for what is not a text, such as an image. Like a String, it never changes, and is passed on without a copy.

```
let image = File.read_bytes("logo.png")?
print("${image.len()} bytes, the first is ${image[0]}")    // 1482 bytes, the first is 137

if image.slice(1, 4) == "PNG".to_bytes() { print("this is a PNG") }

var pixels = image.to_list()        // to change something: a List<UInt8>
pixels[0] = 0
File.write_bytes("broken.png", pixels.to_bytes())?
```

| | Gives |
|---|---|
| `len()` | the number of bytes |
| `bytes[i]` | an Int from 0 to 255 |
| `for byte in bytes`, `for i, byte in bytes` | each of them, also as an Int |
| `starts_with(part)` `ends_with(part)` | a Bool |
| `find(part)` | `Some(position)` of the first `part`, or `None` |
| `slice(start, end)` | the bytes from `start` up to `end`, which is left out |
| `one + other` | both, one behind the other |
| `to_text()` | `Some(text)`, or `None` if they are no UTF-8 |
| `to_list()` | a `List<UInt8>` |
| `text.to_bytes()` | the bytes of a String in UTF-8 |
| `list.to_bytes()` | those of a `List<UInt8>` |

They come from [files](#files), arrive and leave with [requests](#requests-and-responses), and fit into [columns](#rows) such as a `blob`.

- `bytes[i]` and `slice` stop the program if there are no such positions. More than 64 MiB do too.
- They can be compared with `==`, and be the key of a Map or in a [`Plain` struct](#plain-structs). There is no `<`.
- They have no text form, as nobody could read it, and none in JSON. The program decides how to write them there.
- `to_list` and `to_bytes` of a List copy everything.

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

A struct belongs to [one owner](#ownership), so using it elsewhere moves it. It has no operators, unless it is
[`Plain`](#plain-structs). It can have [functions](#methods) and a [text form](#text-forms).

### Plain structs

For something small, such as a position or a colour, a struct can say that it is `Plain`:

```
struct Place: Plain { x: Int, y: Int }

let start = Place { x: 1, y: 2 }
var hero = start                    // a copy; `start` can still be used
hero.x += 1                         // does not change `start`
print(hero == start)                // false

var names: Map<Place, String> = [start: "the door"]
print(names[Place { x: 1, y: 2 }])  // the door
```

- It is copied when it is used, like an Int, so there is no need for `copy(...)`.
- `==` and `!=` compare all its fields. There is no `<`.
- It can be the [key of a Map](#maps) if each of its fields can be one. A Float, a Float32 or a Decimal cannot.
- All its fields have to be `Plain` as well: numbers, Bool, String, Bytes, dates and times, enums without values, other
  structs that say so, and [arrays](#arrays) of these. With a List in it, for example, copying could take long, so that has to be written out.
- A generic struct needs parameters that are `Plain`, as in `struct Line<T: Plain>: Plain { from: T, to: T }`.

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

If no variant has values, `==` and `!=` work. An enum can have [functions](#methods)
and a [text form](#text-forms), just like a struct.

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
  nested.

An Int, a String and a Bool can be matched too, with patterns that are always the same:

```
match key {
    "title" => title = value
    "tags" => tags = value.split(",")
    _ => return wrong(at, "nobody knows `${key}`")
}
```

- For an Int or a String, there has to be a `_`. A Bool has `true` and `false`.
- A pattern can also be a [constant](#constants) for one of these three: `UP => ...`, or `keys.UP => ...` from another file.
- A pattern cannot be a variable or have `${...}` in it. `if` compares with these, and with a Float, a Decimal or a Date.

### if let

`if let` is for one variant, when there is little to do for the others:

```
if let Some(why) = mistake(wish) { return Err(Problem.Wrong(why)) }

if let Paid(amount) = payment {
    total += amount
} else if let Failed(reason, _) = payment {
    print(reason)
} else {
    print("not paid yet")
}
```

It has the patterns of `match`, but not `_` on its own. The names in a pattern only exist in the block behind it. Conditions and `if let` can take turns after `else if`,
but one `if` has either a condition or a pattern.

### Option and Result

These are built in, and their variants are written without the enum's name:

| Type | Variants | For |
|---|---|---|
| `Option<T>` | `Some(value)`, `None` | a value that may be missing |
| `Result<T, E>` | `Ok(value)`, `Err(error)` | something that may fail |

`value?` gives the value inside. If there is none, the function returns the
`None` or `Err` at once, so it must return an Option, or a Result with the same
error type. An enum can also have a [place for errors of another type](#errors-of-another-type).

`None`, `Ok` and `Err` need to know their full type from where they are used: a
declared variable, a parameter, a field or a return type. A `?` in between does not change that, so in
`let order: Order = from_json(json)?` it is known that `from_json` should make an `Order`.

A call that returns a Result cannot be used as a statement. Handle the Result,
or ignore it openly with `let _ = save()`.

### Errors of another type

A function that does several things can fail in several ways. `from` in an enum says into which variant `?` puts an error of this type:

```
enum Problem {
    NotAllowed
    Disk(from FileError)
    Wrong(from String)
}

fn total(path: String) -> Result<Int, Problem> {
    let text = File.read(path)?                // a FileError becomes a Problem.Disk
    let numbers: List<Int> = from_json(text.parse_json()?)?    // a String becomes a Problem.Wrong
    var sum = 0
    for number in numbers { sum += number }
    return Ok(sum)
}
```

- Without `from`, nothing changes: `?` then only passes on errors of the same type.
- A variant with `from` has only this one value. It is still an ordinary variant, for `match` as well as for `Problem.Wrong("...")`.
- There can only be one for each type, or it would not be clear which one `?` makes. In a generic enum, this also goes for types that could turn out to be the same, such as
  `from E` and `from FileError`.
- Only `?` does this, and only one step: if `Problem` were in a variant of another enum, a FileError would not get there by itself.
- `from` is a name like any other in all other places.

`examples/rooms` uses this for the errors of its database and for requests that make no sense.

## Lists

```
var numbers = [3, 1, 2]
let none: List<Int> = []     // an empty list needs a type

numbers[0] = 10
numbers.push(4)
print(numbers[0])
```

Positions count from 0. `list[i]` stops the program if there is no such element;
`list.get(i)` gives an Option instead.

| Method | Does |
|---|---|
| `len()` | number of elements |
| `get(i)` | `Some(element)`, or `None` |
| `push(value)` | adds at the end |
| `insert(i, value)` | adds before position `i` |
| `pop()` | takes out the last element, as an Option |
| `remove(i)` | takes out the element at `i`, which must exist |
| `add(other)` | puts all elements of another List at the end, and takes that List |
| `contains(value)` | a Bool: whether one of them is `==` to this value |
| `slice(start, end)` | a new List with copies of the elements from `start` up to `end`, which is left out |
| `sort()` | puts the elements in order, lowest first |
| `join(separator)` | one String with all elements, and the separator between them |
| `to_bytes()` | the [Bytes](#bytes) of a `List<UInt8>` |
| `wait_all()` `wait_all_ok()` | wait for [many tasks](#many-tasks) |

`contains` works on everything that is [`Equal`](#generic-functions-and-types), and `join` on String. `slice` stops the program
if there are no such positions, or if `end` comes before `start`. The other List of `add` is gone afterwards; to keep it, write `all.add(copy(more))`.

### Sorting

`sort` works on numbers, String, dates and times. For Floats, NaN goes last. A struct or enum can have an order of its own:

```
struct Page: Sortable {
    title: String
    date: Date

    // The newest one comes first.
    fn is_before(self, other: Page) -> Bool { return self.date > other.date }
}

pages.sort()
```

- If none of two is before the other, they stay in their order.
- This order is only for `sort`. To compare two of them elsewhere, call `is_before`, as `<` does not work on them. So a function with
  [`T: Sortable`](#generic-functions-and-types) does not take them either.

## Arrays

An Array has a fixed number of elements, which is a part of its type:

```
const WIDTH = 80

var line: Array<UInt8, WIDTH> = Array.filled(32)    // the same everywhere
line[0] = 65
print(line.len())                                   // 80

let days: Array<Int, 3> = [31, 28, 31]
for i, count in days { print("${i}: ${count}") }
```

Most programs only need a List. An Array is for what never changes its size, such as a line of a screen, a board, or a table that stands in a [constant](#constants).

- The size is a number from 1 to 16,777,216, or a constant. That can be calculated from whole numbers and other such constants: `const CELLS = WIDTH * HEIGHT`.
- `[1, 2, 3]` is an Array where one is needed, and has to have as many elements. Everywhere else, it is a List.
- `line[80]` is an error of the compiler. `line[i]` stops the program if there is no such element, as with a List.
- **It is copied when it is used, if its elements are.** Then it also has `==`, and can be in a [`Plain`](#plain-structs) struct. In fact, the elements are
  only copied once one of the two changes. An Array of Lists belongs to [one owner](#ownership), as they do.
- It cannot have a Task in it, or be the key of a Map. It has no form in [JSON](#json): use a List for that.

| Method | Does |
|---|---|
| `len()` | number of elements |
| `get(i)` | `Some(element)`, or `None` |
| `to_list()` | a List with the same elements |
| `to_bytes()` | its [Bytes](#bytes), if the elements are numbers or have a [`Layout`](#layout) |

A function can take an Array of any type, but not of any size: `fn first<T: Plain>(items: Array<T, 3>) -> T`.

Natively, each element only has as many bytes as it needs, also as part of a struct: 1 for a UInt8, and 4 for a Float32. In the VM, each number has 8.

### Layout

Files, networks and devices have numbers in an order that somebody else has chosen. `Layout` says that a struct looks in memory exactly as it is written:

```
struct Header: Layout {
    kind: UInt16
    flags: UInt16
    size: UInt32
}

fn size_of(file: Bytes) -> Option<UInt32> {
    let header = Header.from_bytes(file, 0)?
    return Some(header.size)
}
```

| | |
|---|---|
| `Header.from_bytes(bytes, at)` | the Header that starts at this position, or `None` if not all of it is there |
| `header.to_bytes()` | the other way |
| `Header.SIZE` | how many bytes it has, here 8 |

- Its fields are whole numbers, Float, Float32, arrays of these, and other structs with a `Layout`. It is `Plain` as well. A Bool or an enum cannot be in it, as a
  byte can also be something else: use a UInt8, and a method that says what it means.
- They come in the order in which they are written, at the places where C has them: a UInt32 at a multiple of 4, and an Int at one of 8. If that leaves a gap, the compiler says so,
  and what to write there: `gap: Array<UInt8, 2>`.
- The lowest byte comes first. In network formats and some files, it is the other way around: `header.size.swap_bytes()` is the number with its bytes in the opposite order.
  All [whole numbers](#small-numbers) have this.
- A struct with type parameters cannot have a `Layout`. But a type parameter can ask for one, as in `<T: Layout>`. That takes numbers and arrays of these too, and is for [raw memory](#raw-memory).

## Maps

```
var ages = ["Ann": 30, "Bo": 41]
let none: Map<String, Int> = [:]

ages["Cy"] = 7               // adds or replaces
ages["Ann"] += 1             // has to exist
```

Keys are Int, Bool, String, Bytes, dates and times, enums without values, or [`Plain` structs](#plain-structs) of
these. Entries stay in the order in which they were added. `map[key]` stops the program if the key is missing;
`map.get(key)` gives an Option instead.

| Method | Does |
|---|---|
| `len()` | number of entries |
| `get(key)` | `Some(value)`, or `None` |
| `has(key)` | whether there is such an entry |
| `remove(key)` | takes out the value, as an Option |
| `keys()` `values()` | a new List with a copy of each |

Items in literals are separated by commas. Lists and maps have no operators and
no text form.

## JSON

```
match body.parse_json() {
    Ok(json) => print(json)
    Err(message) => print(message)    // line 1, column 9: expected `,` or `}`
}
```

A `Json` is an enum that is built in:

```
enum Json {
    Null
    Bool(Bool)
    Number(Decimal)
    String(String)
    Array(List<Json>)
    Object(Map<String, Json>)
}
```

So `match` works on it, and values are made like those of other enums. The text form of a Json is
JSON, on one line:

```
let answer = Json.Object([
    "name": Json.String("Ann"),
    "age": Json.Number(to_decimal(41)),
])
print(answer)    // {"name":"Ann","age":41}
```

Its methods look for something and give an Option, so with `?` a function can read what it needs
and does not have to look at what is there instead:

```
fn read(json: Json) -> Option<User> {
    return Some(User {
        name: json.get("name")?.string()?,
        age: json.get("age")?.int()?,
    })
}
```

| Method | Gives |
|---|---|
| `get(name)` | `Some(field)` if it is an object with this field, even if that is `null` |
| `bool()` `string()` `decimal()` | what is in it, if it is that kind of value |
| `int()` | the same for a number that is whole and fits, so for `3` and `3.0` |
| `float()` | the nearest Float to a number |
| `array()` `object()` | a List of Json, or a Map from String to Json |

`parse_json` takes what [RFC 8259](https://www.rfc-editor.org/rfc/rfc8259) describes, with these limits:

- A name can appear only once in an object.
- Numbers are Decimals. Digits behind the point that do not fit are rounded, and a number with more
  than 34 digits before it is an error.
- Text can be nested 128 levels deep. This does not apply to values that a program makes.

### JSON from structs and back

A struct that names `ToJson` can be turned into JSON, and one that names `FromJson` can be read from it:

```
struct Line: ToJson + FromJson {
    item: String
    count: Int
}

struct Order: ToJson + FromJson {
    id: Option<String>
    lines: List<Line>
    at: Date
}

fn read(body: String) -> Result<Order, String> {
    let order: Order = from_json(body.parse_json()?)?
    if order.lines.len() == 0 { return Err("an order needs at least one line") }
    return Ok(order)
}

let order = Order { id: None, lines: [Line { item: "tea", count: 2 }], at: Date.new(2026, 12, 24) }
print(to_json(order))    // {"id":null,"lines":[{"item":"tea","count":2}],"at":"2026-12-24"}
```

`to_json(value)` gives a Json. `from_json(json)` gives a Result with whatever type is wanted there, or with a
String that says what is wrong. If nothing else names the type, `Order.from_json(json)` does. `order.to_json()` works as well.

| Type | JSON | When reading |
|---|---|---|
| Int, [small whole numbers](#small-numbers), Decimal | a number | all but a Decimal have to be whole and fit, so `3.0` is fine and `3.5` is not |
| Float, Float32 | the number with the digits that `print` shows | the nearest one |
| Bool, String, Json | the same | |
| Date, Time | a text, `"2026-12-24"` or `"2026-12-24T09:30:00Z"` | the same forms as `parse_date` and `parse_time` |
| `Option<T>` | `null`, or the value | a field that is missing is `None` too |
| `List<T>`, `Map<String, T>` | an array, an object | |
| a struct with the trait | an object with its fields, in their order | other fields in the JSON are ignored |
| an enum with the trait | a text with the name of the variant | any other text is an error |

- Nothing else has a form in JSON, such as Bytes, a Duration, a Map with other keys, or an enum with values. If a field has such a
  type, the struct needs functions of its own.
- `Some(None)` and `Some(Json.Null)` become `null` too, so they are read as `None`.
- A Json cannot hold a Float that is NaN, infinite, or 1e34 and more. `to_json` [stops](#stopping) the program then. Of tiny
  ones, it keeps 34 digits behind the point.

The Result says where the first mistake is, and what should be there. It never shows the value, which can be a password:

```
lines[0].count: expected a whole number, found a text
lines[2].item: missing
prices["green tea"]: expected a number, found null
expected an object, found a list
```

If a field or variant has another name in JSON, that stands behind `as`. Messages use this name too:

```
enum Status: ToJson + FromJson {
    Open as "open"
    Shipped as "in-transit"
}

struct Parcel: ToJson + FromJson {
    status: Status
    created_at: Time as "createdAt"
}
```

For `{"status": "sent"}`, the message is `status: expected "open" or "in-transit", found another text`. A name that is not like one
in a program stands in brackets there, as in `["in-transit"]: missing`.

A struct or enum can have functions of its own instead. An enum with values needs them, and so does a struct with `private`
fields, as the compiler would show these to others, or let others choose them:

```
enum Payment: ToJson + FromJson {
    Open
    Paid(Date)

    fn to_json(self) -> Json {
        return match self { Open => Json.Null, Paid(on) => to_json(on) }
    }

    fn from_json(json: Json) -> Result<Payment, String> {
        let paid: Option<Date> = from_json(json)?
        return Ok(match paid { Some(on) => Payment.Paid(on), None => Payment.Open })
    }
}
```

Inside a function of its own, `from_json` and `to_json` still mean the built-in ones. The place of a mistake is put in front
of what these functions say, as in `orders[0].payment: expected a text, found a number`. If their message starts with a place
itself, such as `[2]: ` or `name: `, the two become one.

`ToJson` and `FromJson` can be asked for like other [constraints](#generic-functions-and-types), also by a type or a
trait: `struct Page<T: ToJson>: ToJson { items: List<T> }`. Without them, functions with these names are like any other.

## Files

```
fn count_visit() -> Result<Int, FileError> {
    let before = match File.read("visits.txt") {
        Ok(text) => text
        Err(error) => match error { NotFound => "", _ => return Err(error) }
    }
    File.write("visits.txt", "${before}x")?
    return Ok(before.len() + 1)
}
```

| Call | Gives |
|---|---|
| `File.read(path)` | the whole text |
| `File.write(path, text)` | the size in bytes. Makes the file, or replaces what was in it |
| `File.append(path, text)` | the size in bytes. Makes the file, or adds to its end |
| `File.read_bytes(path)` `File.write_bytes(path, bytes)` `File.append_bytes(path, bytes)` | the same with [Bytes](#bytes), for files that are no text |
| `File.list(folder)` | a List with the names of all files and folders in it, in the order of `sort` |
| `File.remove(path)` | a Bool: whether there was such a file |
| `File.make_folder(path)` | a Bool: whether it is new. Makes the folder, and all that are missing on the way to it |

All of them give a `Result<..., FileError>`:

```
enum FileError {
    NotFound          // no such file, or no such folder to put it in
    NotAllowed        // by the system
    NotText           // not valid UTF-8, for `read` and for a name that `list` finds
    Failed(String)    // anything else, in the words of the system
}
```

`FileError` is built in, and has a text form.

- A path starts at the folder in which the program was started, unless it starts with `/`. `"."` is that folder.
- Only normal files can be used, or links to them. Folders cannot be removed yet.
- If there is a file where `make_folder` needs a folder, that is a `Failed`.
- A file with more than 64 MiB does not fit into a String or Bytes, so reading it gives an error. If it needs more memory than
  there is, the program stops with R0010.
- `Ok` means that the system has all of it. If the power fails right afterwards, it can still be lost. After an `Err`,
  a part may have been written.
- With `cns run`, all tasks wait while a file is used. In a native program, the others go on, but nobody finds half of what somebody else writes there. In both, a task that is
  stopped has either not started to write or is done.
- If two tasks read the same file and then write it, one can undo what the other did.
  [`--seeds`](#finding-mistakes-in-the-order) finds such mistakes.

With `cns run --now <time>`, `--seed <n>` or `--seeds <n>`, programs read the real files, but nothing they do changes
the disk. What they write or remove stays in memory until the end, and they see it themselves. So every run
starts with the same files. At the end, `cns` lists the files that would have changed, and the new folders. Such a run does not
know whether the system would allow making or removing a file in some folder.

`examples/expenses.cns` keeps a list in a file.

## Arguments

`Env.args()` is a `List<String>` of what comes after the name of the program:

```
$ cns run -- pages out
$ cns build --native -o site
$ ./site pages out
```

Both start the program with `pages` and `out`. With `cns run`, everything after `--` belongs to the program, also what looks like an option of `cns`.

- Without arguments, the List is empty. This is always so in [tests](#tests), so it helps to give them to a function that a test can call.
- What is not valid UTF-8 is replaced by `\u{fffd}`.
- This belongs to the [effect](#effects) `env`.

## Input

`Input.line()` waits until somebody has typed a line, and gives it as an `Option<String>`. `None` says that there will be no more:

```
fn main() {
    print("What is your name?")
    match Input.line() {
        Some(name) => print("Hello ${name}")
        None => print("Nobody there")
    }
}
```

The input can also be a file or what another program prints, as in `./words < text.txt`.

- The end of the line, `\n` or `\r\n`, is not in the String. The last line does not need one.
- While a [task](#tasks) waits for a line, the others go on. If several wait, each line goes to the one that has waited longest. A task that is stopped takes no line away.
- What is not valid UTF-8 is replaced by `\u{fffd}`. A line with more than 64 MiB stops the program with R0005.
- In tests, and with `--now`, `--seed` or `--seeds`, nobody types anything. So it is always `None`.
- Like `print`, this is no [effect](#effects).
- Single keys cannot be read yet, only whole lines.

`cns run -- play` in `examples/caves` is a game that is played this way.

## Environment variables

`Env.get(name)` gives the value of an environment variable, as an `Option<String>`:

```
fn port() -> Int {
    let text = match Env.get("PORT") { Some(text) => text, None => return 8080 }
    return match text.parse_int() { Some(port) => port, None => 8080 }
}
```

This is for what is different on each computer, or should not be in the source, such as passwords. If a program cannot do without
a variable, it is best to look at the start whether it is there.

- A variable without a value is `Some("")`.
- If the value is not valid UTF-8, it is `None`.
- A program cannot change its variables.
- Simulated runs get the real ones as well.
- This is an [effect](#effects) of its own, `env`. So a package cannot read passwords there unless the project allows it.

## Methods

Functions can be written inside a struct or enum:

```
struct Account {
    owner: String
    balance: Int

    fn new(owner: String) -> Account {
        return Account { owner: owner, balance: 0 }
    }

    fn is_empty(self) -> Bool { return self.balance == 0 }

    fn deposit(mut self, amount: Int) { self.balance += amount }

    fn close(take self) -> String { return self.owner }
}

var account = Account.new("Ann")
account.deposit(50)
print(account.is_empty())
let owner = account.close()        // `account` is gone
```

A function that starts with `self` is a method, and is called on a value. How
`self` is written says what the method may do with that value, just as with other
[parameters](#functions):

| Written | The method |
|---|---|
| `self` | reads the value |
| `mut self` | changes it, so it must be in a `var` or something else that may change |
| `take self` | becomes its owner |

`self` has no type, because it is always the type around it. The call needs no
mark, as with the methods of List and Map. Everything else about `mut` and `take`
is the same: in `a.join(b)`, `a` and `b` cannot be the same value if `join` changes `a`.
A method with `mut self` can replace the whole value with `self = ...`.

A function without `self` belongs to the type, and is called on its name, as in
`Account.new("Ann")`.

Two functions in one type cannot have the same name, nor can a function and a field
or variant. Inside a type, always write `self.balance` and `self.deposit(5)`; the short
names mean something else.

In a generic type, functions can use its type parameters, and add their own:

```
struct Stack<T> {
    items: List<T>

    fn new() -> Stack<T> { return Stack { items: [] } }
    fn push(mut self, item: take T) { self.items.push(item) }
}

var stack: Stack<Int> = Stack.new()
stack.push(1)
```

They can rely on the constraints written with the type, as in `struct Set<T: Key>`.
A function without `self` has to have the type parameters of its type in its
parameters or result.

### Text forms

A struct or enum has a text form if it has this method:

```
struct Point {
    x: Int
    y: Int

    fn to_string(self) -> String { return "(${self.x}, ${self.y})" }
}

let point = Point { x: 1, y: 2 }
print("at ${point}")               // at (1, 2)
```

It is used by `print`, `to_string(...)` and `"${...}"`, and the type then has the
constraint `Text`. There is no automatic text form, so nothing is shown by
accident, such as a password in a log.

## Generic functions and types

A function, struct or enum can leave types open. Their names go in `<...>`:

```
struct Pair<A, B> { first: A, second: B }

enum Tree<T> {
    Leaf
    Node(T, List<Tree<T>>)
}

fn first<T>(items: List<T>) -> Option<T> {
    return match items.get(0) {
        Some(item) => Some(copy(item))
        None => None
    }
}

let pair = Pair { first: 1, second: "x" }    // a Pair<Int, String>
let number = first([3, 4])                   // an Option<Int>
```

Types are never written in a call or a new value. They follow from the values,
or else from where the result goes: a declared variable, a parameter, a field or
a return type. If neither settles them, write the type, as in
`let tree: Tree<Int> = Tree.Leaf`.

Inside, nothing is known about such a type, so a value of it can only be stored,
passed on and copied. It counts as one that moves. To do more, say what the type
has to be able to do:

| Constraint | Allows | Types |
|---|---|---|
| `T: Equal` | `==` `!=` | numbers, Bool, String, Bytes, dates and times, enums without values, [`Plain` structs](#plain-structs), [arrays](#arrays) of these |
| `T: Plain` | values are copied when used, `==` `!=` | the same |
| `T: Key` | keys of a Map, all of `Plain` | whole numbers, Bool, String, Bytes, dates and times, enums without values, `Plain` structs of these |
| `T: Sortable` | `<` `<=` `>` `>=`, `sort` on a List, all of `Plain` | numbers, String, dates and times. For others, it is only for [`sort`](#sorting) |
| `T: Layout` | [raw memory](#raw-memory) with a `Pointer<T>`, all of `Plain` | whole numbers, Float, Float32, structs with a [`Layout`](#layout), arrays of these |
| `T: Number` | `+` `-` `*` `/` `%`, all of `Sortable`, text | all numbers |
| `T: Text` | `print`, `to_string`, `"${...}"` | numbers, Bool, String, dates and times, Json, types with a [text form](#text-forms) |
| `T: ToJson` | `to_json` | what has a [form in JSON](#json-from-structs-and-back) |
| `T: FromJson` | `from_json` | the same |
| `T: sql.Row` | `all` and `first` of a [database](#databases) | what can be a [row](#rows) |

```
fn largest<T: Number>(items: List<T>, start: T) -> T {
    var best = start
    for item in items {
        if item > best { best = item }
    }
    return best
}
```

Others can be defined as [traits](#traits). Several are joined with `+`, as in
`<T: Key + Text>`. Values of a type with `Plain`, `Key`,
`Sortable` or `Number` do not move. A literal such as `0` is an Int, not a `T`, so a function
like this takes its starting value as a parameter.

A mistake in generic code is reported there, not where the code is used. Every
type parameter must appear in a field, a variant, a function's parameters or its
result, or in a trait that such a parameter asks for.

## Traits

A trait is a set of methods that a type can have. Generic code can ask for it:

```
trait Storable {
    fn key(self) -> String
    fn touch(mut self)
}

struct Note: Storable {
    text: String
    changes: Int

    fn key(self) -> String { return "note-${self.text}" }
    fn touch(mut self) { self.changes += 1 }
}

fn save<T: Storable>(item: mut T) -> String {
    item.touch()
    return item.key()
}

var note = Note { text: "hi", changes: 0 }
print(save(mut note))
```

- A struct or enum names its traits after its own name, joined with `+`. It has to have
  each of their methods exactly as the trait declares them, including `mut` and `take`.
- A type with the right methods does not have a trait by itself; it has to say so.
- A function in a trait can have [a body](#default-methods), and a trait can
  [require others](#traits-that-require-others).
- Functions in a trait have `self`, and no type parameters.
- Built-in types have no traits, and only the declaration of a type can give it one.
- For `ToJson` and `FromJson`, the [compiler writes the functions](#json-from-structs-and-back). `Sortable` asks for
  [`is_before`](#sorting), and `Plain` says that a struct [is copied](#plain-structs).
- A trait is not a type. There is no `List<Storable>` with different types in it; use an
  enum for that.

### Default methods

A function in a trait can have a body. Types with the trait get this function,
unless they write their own:

```
trait Shape {
    fn area(self) -> Float
    fn is_large(self) -> Bool { return self.area() > 10.0 }
}

struct Square: Shape {
    side: Float
    fn area(self) -> Float { return self.side * self.side }
}

print(Square { side: 4.0 }.is_large())    // true
```

The body works for any type with the trait, so it can only use what the trait has or requires,
and not the fields of a type. If two traits of a type both have a body for the same
function, the type has to write its own.

### Traits that require others

```
trait Keyed { fn key(self) -> String }

trait Saved: Keyed + Text {
    fn line(self) -> String { return "${self.key()} = ${self}" }
}

struct Note: Saved {
    text: String
    fn key(self) -> String { return "note" }
    fn to_string(self) -> String { return self.text }
}

print(Note { text: "hi" }.line())         // note = hi
```

A type that names `Saved` also has `Keyed`, so it needs the functions of both, and
with `T: Saved` generic code can use both. A trait can also require `Text`, `Equal`, `Plain` and
`Key`; the last three are only possible for enums without values and `Plain` structs. A trait can give a body to a
function of a trait that it requires, and that one is then used. A trait with
requirements needs no functions of its own. It can require at most 100 others,
counting those that these require.

### Traits with open types

A trait can leave types open. What they are follows from the type that has the trait:

```
trait Repository<T> {
    fn find(self, id: Int) -> Option<T>
}

struct Names: Repository<String> {
    all: List<String>
    fn find(self, id: Int) -> Option<String> { return self.all.get(id) }
}

fn find_or<T, R: Repository<T>>(repo: R, id: Int, otherwise: T) -> T {
    return match repo.find(id) {
        Some(value) => copy(value)
        None => copy(otherwise)
    }
}

print(find_or(Names { all: ["Ann"] }, 3, "nobody"))    // T is String
```

A type can have a trait only once, so not both `Repository<Int>` and
`Repository<String>`. To ask for a method that takes another value of the same type,
write `trait Ordered<T> { fn before(self, other: T) -> Bool }` and
`fn sort<T: Ordered<T>>(items: mut List<T>)`.

## Modules

Each file is a module. Its name is where the file is, without `.cns`:

```
my-api/
    common.toml
    src/
        main.cns          the program starts at `main` in here
        users.cns         import users
        shop/orders.cns   import shop/orders
```

```
import users
import shop/orders
import shop/old_orders as old

fn main() {
    let ann = users.new("Ann")
    var order = orders.Order { user: ann, status: orders.Status.Open }
    orders.pay(mut order, 5.0)
    let all: List<orders.Order> = [order]
}
```

- Imports go at the top of a file. A path always starts at `src`, also in files
  that are in a folder themselves.
- What a module contains is written after its name: the last part of the path, or
  the name given with `as`. A variable with the same name hides the module.
- Names of modules consist of `a` to `z`, digits and `_`.
- `import std/http` imports a module of the standard library. There are three so far: `std/http` for [HTTP](#http),
  `std/sql` for [databases](#databases), `std/raw` for [raw memory](#raw-memory), and `std/bare` for [interrupts and ports](#interrupts-and-ports).
- Files can import each other.

Other modules can use only what is declared with `pub`:

```
pub struct User { name: String }

pub fn new(name: String) -> User { return User { name: check(name) } }

fn check(name: String) -> String { return name }    // only for this file
```

The fields and variants of a `pub` type can be used as well, except for fields
marked with `private`. What is `pub` cannot have a private type in its fields,
variants, parameters or result. A `private` field can have one.

Functions in a type are private as well unless they are marked with `pub`. The
exceptions are `to_string` and the methods that a `pub` trait of the type asks for, which can be used
wherever the type can. The functions in a `pub` trait are always `pub`.

```
pub struct User {
    name: String

    pub fn rename(mut self, name: String) { self.name = check(name) }
}
```

A field marked with `private` can only be used in the file of its struct:

```
pub struct Account {
    owner: String
    private balance: Int

    pub fn new(owner: String) -> Account { return Account { owner: owner, balance: 0 } }
    pub fn balance_now(self) -> Int { return self.balance }
}
```

Other files cannot read or change `balance`. They cannot write
`bank.Account { ... }` either, since that needs a value for every field, so they have to
call a function such as `bank.Account.new("Ann")`. They can still copy, store and pass
on the whole value. All code in the file of the struct can use the field, not only
its methods.

### common.toml

This file marks the folder of a project:

```
[package]
name = "my-api"
version = "0.1.0"
```

The name consists of `a` to `z`, digits and `-`. The version may be left out. `cns new my-api` makes this file, a
first program with a test in `src/main.cns`, and a `.gitignore`.

In a project, `cns run`, `cns test`, `cns check`, `cns build` and `cns effects` need no file name. `cns test`, `cns check`
and `cns effects` then cover every file in `src`, including those that nothing imports yet.
`cns build` writes `my-api.csbc` next to `common.toml`.

Without a project, `cns run main.cns` finds modules next to `main.cns`.

With `[app]`, a program with a window is an [app](#apps). With `[godot]`, it is a [game with Godot](#games-with-godot).

### Packages

A project can use code from other folders that have a `common.toml`:

```
work/
    my-api/
        common.toml
        src/main.cns
    money/
        common.toml
        src/lib.cns       import money
        src/rates.cns     import money/rates
```

`my-api/common.toml` says where they are, starting at its own folder:

```
[package]
name = "my-api"

[dependencies]
money = { path = "../money" }
```

- The name before the `=` is what imports in this project start with. It consists of
  `a` to `z`, digits and `_`, and can differ from the name that the package has itself.
- That name alone stands for `src/lib.cns` in the package. Its other files can be
  imported too, and everything marked with `pub` in them can be used.
- The name cannot be the same as that of a file or folder in `src`.
- Each package uses only what its own `common.toml` lists. To use a package that
  one of your packages uses, list it as well.
- A package that is used in several places is still the same one, so its types match.
- Packages cannot use each other in a circle.
- A package cannot use files unless `allow = ["fs"]` is in its line. See [Effects](#allow).

A project without `src/main.cns` is a library. `cns check` checks all of it, and there
is nothing to run or build. In a project, `cns check` covers the project itself and what
it imports, but not unused files of other packages. A file made by `cns build`
contains everything it needs.

## Effects

An effect is something a function has to do with the world outside of the program. There are five: `fs` is using
[files](#files), `net` is using the network, with [HTTP](#http), `sql` is using a [database](#databases), `env` is reading
[environment variables](#environment-variables) or [arguments](#arguments), and `raw` is [calling C](#calls-to-c) or [Godot](#calling-godot), or using [raw memory](#raw-memory), which can do anything. `print`, `Input.line`, the clock and `sleep` are no effects. The compiler works out which
functions have which effects, and nothing in the source says so.

`cns effects` shows the effects of the project and of each package it uses, directly or not:

```
$ cns effects
shop      fs    main (src/main.cns:4:11) > report.save (../report/src/lib.cns:6:12) > File.write
money     none
report    fs    save (../report/src/lib.cns:6:12) > File.write
```

After each effect is the shortest way there. Here `main` calls `report.save` in line 4, which calls `File.write`. What
the standard library does inside is left out.

- A function has an effect if it calls something that has it, also with `spawn`.
- All functions in the project and in the files it imports are looked at, even if nobody calls them. For a package of
  which nothing is imported, it says `not imported`.
- `cns effects hello.cns` does the same for one program. A `.csbc` file does not say what is from which package.

A function can call a method of a type that it leaves open. That **counts for the code that chose the type**:

```
// ../jobs/src/lib.cns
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

`retry` has no effects, although it calls `run`. If `main` calls it with an `Export` whose `run` writes a file, it is
`main` that has the effect. The same goes for the text form of an open type, as in `"${job}"`.

A [function that is a value](#functions-as-values) counts for whoever names it, called or not. With `run_all([save, load])`, that is the function in which this line is, and `run_all` has
no effects. So a package that is only given a function needs no `allow` for it. A constant with a function in it counts for whoever uses the constant.

### allow

The project itself can do everything, and so can the standard library. A package has no effects, unless its line in
`common.toml` allows them:

```
[dependencies]
money = { path = "../money" }
report = { path = "../report", allow = ["fs"] }
```

For all effects, it would be `allow = ["fs", "net", "sql", "env", "raw"]`. Without this `allow`, `cns run`, `cns check` and `cns build`
report the first call that needs it:

```
[E0602] Error: `report` is not allowed to use files
   ╭─[ src/main.cns:4:11 ]
   │
 4 │     match report.save("orders.txt", ["tea: 2", "cake: 1"]) {
   │           ────────────────────────┬───────────────────────
   │                                   ╰───────────────────────── this leads to `File.write`
```

- Only what is called matters. If the project calls nothing of `report` that uses files, it needs no `allow`.
- It does not matter how far away the file is used. If `report` leaves that to a package `disk`, both lines need `allow`:
  that of `report` in this project, and that of `disk` in the `common.toml` of `report`.
- A line is about the calls from its own project. Another package that uses `report` has a line of its own.
- A method called through a trait counts for the code that chose the type, as above. `jobs` needs no `allow` to run an
  `Export` of the project. If `Export` is from a package, that package needs it.
- A value can have a type from a package that the project does not list. Its methods can use files if there is a way
  to that package on which every line allows it. Once the project lists the package, only that line counts.
- `allow` that is not needed is no error, but `cns effects` shows it.

`cns effects` also works if something is not allowed. It shows the effects first, and then the errors.

## Limits of types

A struct has at least one field and an enum at least one variant. A type can
contain itself only by way of a List or Map, as in
`struct Folder { folders: List<Folder> }`. A type holds at most 256 values,
counting everything inside it and every variant, and nests at most 32 levels. A Decimal
counts as two.
What is in a List, Map or Channel does not count, and an Array counts like one of its elements. A struct with a
[`Layout`](#layout) has at most 16 MiB. A program has at most 64 MiB of source.

A type written with all its parts, such as `Map<String, List<Int>>`, nests at most
32 levels and names at most 200 types. A program uses at most 10,000 different
generic types and 10,000 versions of generic functions, which together may be as
long as 8 MiB of source. Code that would need them
without end, such as a function on `T` that calls itself with a `List<T>`, is
an error.

## Ownership

Every struct, Sql, List and Map has one owner, except [`Plain` structs](#plain-structs), and so has every enum or [Array](#arrays) with one of these
somewhere inside, such as `Option<User>`. Storing it in another variable or field, returning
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

Everything else is never moved. It is copied when used. A copy of a Channel is the same channel, and one of a
`sql.Database` the same database.

An element belongs to its List or Map. It can be read and changed in place, but to
keep it elsewhere, copy it or take it out:

```
print(users[0].name)
users[0].name = "Bo"
let a = copy(users[0])
let b = users.remove(0)
let c = users[0]             // error: still belongs to `users`
```

The same goes for what `get` finds and for the variables of a loop.

A name for a value that moves in a `match` pattern refers to that part of the
matched value:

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

- Int, and other [whole numbers](#small-numbers) where one is needed: `42`, `1_000`, `0xff`
- Float, or Float32 where one is needed: `1.5`, `2.0e-3`
- Decimal: `1.50d`, `3d`
- String: `"text"`, on one line. Escapes: `\n \t \r \0 \" \\ \$`.
- `"${expression}"` inserts the text form of a value.
- Sql: `sql"select 1"`, also over several lines, see [Queries](#queries)

## Variables

```
let name = "x"        // cannot change
var count: Int = 0    // can change; the type is optional
count += 1
```

A name can be defined once per block. An inner block may reuse a name from an
outer one.

## Constants

```
const WIDTH = 32
const AREA = WIDTH * HEIGHT
const HEIGHT = 10 + 2 * 3
const PRICE: Decimal = 19.99d
const TITLE = "${WIDTH} × ${HEIGHT}"
const START = Place { x: 1, y: HEIGHT - 1 }

pub const LONGEST_WAIT = Duration.minutes(2)

struct Place: Plain { x: Int, y: Int }
```

A constant stands next to the functions of a file, in any order. It is calculated once, when compiling, and then its value stands wherever its name does. So it costs nothing
while the program runs, and a mistake such as `1 / 0` is an error of the compiler. The type can be left out where the value shows it.
Others can use it with `pub`: `game.LONGEST_WAIT`.

| It can be | It can be made of |
|---|---|
| numbers, Bool, String | literals, `Float.PI`, `"${...}"`, all operators, and [what a Float can do](#calculating-with-float) |
| [vectors](#vectors) | `Vector3.new(0.0, 1.0, 0.0)`, and their operators |
| Duration, Date | `Duration.minutes(2)` and the others like it, `Date.new(2028, 2, 29)` |
| [functions](#functions-as-values) | their names |
| a [Pointer](#raw-memory) | `raw.at(0xb8000)` |
| [`Plain`](#plain-structs) structs, and enums, Options and Results that hold only what is in this table | other constants, also of other files, and their fields |
| [arrays](#arrays) of all these | `[1, 2, 3]`, `Array.filled(0)`, and `len()`, `get(i)` and the elements of other constants |
| | `to_int`, `to_float` and the others like it, `to_string`, and what [small numbers](#small-numbers) have, such as `UInt8.low(n)` |

Nothing else can be called, and there is no `if` or `match`. There are no constants of Bytes yet. A List, a Map and all that belongs to somebody cannot be constants, as each use would have to copy them.
A function that returns one does the same, and shows that it makes a new one each time.

An Array is there once, however often its name is used:

```
const TILES: Array<Tile, 2> = [
    Tile { char: "#", is_open: false },
    Tile { char: ".", is_open: true },
]

struct Tile: Plain { char: String, is_open: Bool }
```

A constant cannot change. A variable with the same name hides it, as in an inner block. By custom, constants are written in capitals, but `cns` does not ask for it.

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
must be a `var`, a `mut` parameter, or a field or element of one. A value that a function
only reads or changes still belongs to the caller, so it cannot be moved or
returned; `copy` it instead.

A place passed as `mut` cannot be passed again in the same call, except as a
plain value such as an Int field. Two elements of one List or Map count as the same
place, since their positions may be equal. Arguments and operands are evaluated from left
to right, so in `n + next(mut n)` the first `n` is the value before the call.

A function with a return type must return on
every path. Without one it returns nothing, and a call to it is not a value.

### Functions as values

The name of a function, without parentheses, is a value:

```
fn twice(n: Int) -> Int { return n * 2 }

fn each(numbers: List<Int>, change: fn(Int) -> Int) -> List<Int> {
    var all: List<Int> = []
    for number in numbers { all.push(change(number)) }
    return all
}

fn main() {
    print(each([1, 2, 3], twice)[2])    // 6
}
```

Its type says what it takes and gives, with `mut` and `take`: `fn(mut Game, Int) -> Bool`, or `fn()` for one that takes and gives nothing. Two functions fit in the same
place only if their types are the same.

Such a value is copied, like an Int. It can be in a variable, a List, a Map, an enum, a field or a [constant](#constants), and a function can return it. What is in a field is
called like a method:

```
struct Action {
    name: String
    run: fn(mut Game, Int) -> Bool
}

let actions = [Action { name: "jump", run: jump }, Action { name: "rest", run: rest }]
for action in actions {
    if action.run(mut game, 1) { print(action.name) }
}
```

- **A generic function** can be a value where its types follow from what is needed there, as in `map(numbers, show)`. Otherwise, a variable can say them:
  `let same: fn(take String) -> String = identity`.
- Functions of other files (`keys.jump`) and of types (`Point.new`) can be values too. A private one can as well, where its name can be used. Others can then call it, as in
  `return run_far`.
- **There are no functions without a name,** and none that remember variables from around them. What a function needs is passed to it.
- There is no `==` for functions, and no text form. They are no keys, and cannot be in a `Plain` struct or in JSON.
- Methods with `self`, and what is a part of the language such as `print`, are no values. A function that calls them is one.
- What it does [counts for whoever names it](#effects).
- `spawn run(1)` starts a [task](#tasks) with it.

## Statements

- `if`, `else if`, `else`: conditions are `Bool`, without parentheses. [`if let`](#if-let) has a pattern instead. An `if` can also
  [give a value](#if-that-gives-a-value).
- `while condition { }`
- `for i in start..end { }`: Ints, end excluded, end evaluated once.
- `for item in list { }`, or `for i, item in list { }` for the position as well.
- `for key, value in map { }`. Use `_` for one that is not needed.
- `for value in channel { }`, see [Channels](#channels)
- `break`, `continue`, `return`
- `scope { }` and `scope limit n { }` for [tasks](#tasks)

A loop goes over a List or Map as it was when the loop started. Changing the
variable inside the loop does not affect the loop.

A statement ends at a line break; `;` separates statements on one line. An
expression continues on the next line if that line starts with a binary operator
other than `-`, or anywhere inside parentheses or square brackets.

A computed value that is not used is an error, unless it comes from a call to a
function or to a method that changes something.

### If that gives a value

```
let name = if i == 0 { "th" } else { "td" }

let number = if let Some(number) = text.parse_int() { number } else { return Err("`${text}` is no number") }
```

Where a value is needed, an `if` needs an `else`. In each pair of braces is only the value, or a block that leaves with `return`, `break` or `continue`, as in the arms of a
`match`. All values have the same type, and only the one that is chosen is calculated.

## Operators

From tightest to loosest:

| Operators | On |
|---|---|
| `value.field` `value[key]` `value?` | structs; List, Map and Bytes; Option and Result |
| `-x` `!x` `~x` | numbers, [vectors](#vectors) and Duration; Bool; [bits](#bits) of whole numbers |
| `*` `/` `%` | two numbers of the same type; `*` and `/` also two [vectors](#vectors), or a vector and a Float; for Duration see [Dates and times](#dates-and-times) |
| `+` `-` | two numbers or vectors of the same type, and for dates and times; `+` also joins two Strings, two Bytes, or two Sql |
| `<<` `>>` `&` `^` <code>&#124;</code> | [bits](#bits) of whole numbers, always with parentheses next to other operators |
| `<` `<=` `>` `>=` | two numbers, Strings, Dates, Times or Durations of the same type |
| `==` `!=` | two values of one type, except enums with values, lists, maps, and structs that are not [`Plain`](#plain-structs) |
| `&&` | Bool; the right side runs only if needed |
| <code>&#124;&#124;</code> | Bool; the right side runs only if needed |

Comparisons cannot be chained. Division of whole numbers rounds toward zero, and `%` takes
the sign of the left side.

## Small numbers

Int and Float are right for nearly everything. For files, devices, graphics and libraries in C, there are numbers that take fewer bits:

| Type | Values |
|---|---|
| `Int8` | -128 to 127 |
| `Int16` | -32,768 to 32,767 |
| `Int32` | -2,147,483,648 to 2,147,483,647 |
| `UInt8` | 0 to 255 |
| `UInt16` | 0 to 65,535 |
| `UInt32` | 0 to 4,294,967,295 |
| `UInt64` | 0 to 18,446,744,073,709,551,615 |
| `Float32` | 32-bit IEEE 754 numbers, with 6 to 9 digits |

```
let red: UInt8 = 200
let sum = red + 55           // 255, a UInt8
let wide = to_int(red) + 56  // 256, an Int
let more = red + 56          // stops the program
```

- **They calculate like Int and Float**, only with numbers of the same type. What does not fit [stops](#stopping) the program.
- **A number in the source takes the type that is needed there**, also if it is calculated from such numbers alone: `let mask: UInt16 = 1 << 15`. One that does not
  fit, such as `let red: UInt8 = 256`, is an error of the compiler. Where nothing asks for a type, it is an Int or a Float.
- A Float32 is rounded after each step. It shows only the digits that it has: `0.1 + 0.2` is `0.3` with this type.
- Positions in a List, lengths and the numbers of `for i in 0..n` are always Ints.
- **In a native program, a List of them only takes as much memory as they need:** 1 byte for each UInt8, and 4 for each Float32. So do those in the structs of a List. In a Map, in a variable and in the VM, each takes 8 bytes, like an Int.

| | Gives |
|---|---|
| `to_uint8(n)`, `to_int32(n)` and so on, for each type | the same number in this type. It can come from any whole number, Float or Float32, whose fraction is dropped. If it does not fit, the program stops |
| `to_float32(n)` | the nearest Float32, from the same types |
| `UInt8.low(n)`, `Int32.low(n)` and so on, also `Int.low(n)` | only the lowest bits of a whole number, so `UInt8.low(300)` is 44. This always works |
| `a.wrapping_add(b)`, `wrapping_sub`, `wrapping_mul` | the same as `+`, `-` and `*`, but it goes around at the end: 250 and 10 give 4 in a UInt8. This is for checksums and random numbers. Int has it too |
| `n.swap_bytes()` | the number with its bytes in the opposite order, for formats in which the highest one comes first, see [`Layout`](#layout). Int has it too |

`to_int`, `to_float`, `to_decimal` and `to_string` take them as well.

They can be in [JSON](#json-from-structs-and-back) and in [columns](#rows), can be patterns in a `match`, and the whole ones can be keys of a Map. Everything that is there for
[`T: Number`](#generic-functions-and-types) works with them too.

### Bits

These are for all whole numbers, also Int:

| | Gives |
|---|---|
| `a & b` | the bits that are in both |
| <code>a &#124; b</code> | the bits that are in one of them, or in both |
| `a ^ b` | the bits that are in only one of them |
| `~a` | all bits that are not in `a` |
| `a << n` | moves the bits up by `n`. Those that leave at the top are gone |
| `a >> n` | moves them down. A type with a sign keeps it, so `-8 >> 1` is `-4` |

```
fn packed(red: UInt8, green: UInt8, blue: UInt8) -> UInt32 {
    return (to_uint32(red) << 16) | (to_uint32(green) << 8) | to_uint32(blue)
}

let green = UInt8.low(color >> 8)
```

- Both sides have the same type. Only `n` is always an Int. If it is not from 0 to the number of bits in the type, the program stops.
- **Next to other operators, they need parentheses**, and also next to each other: `(flags & 4) == 0`. Without them, C and Python understand this differently, so it is an error here.
  Only a row of the same one needs none, as in `a | b | c`.
- `&=`, `|=`, `^=`, `<<=` and `>>=` change a variable, like `+=`.

## Built-in functions

`print(value)`, `to_string(value)`, `to_int(number)`,
`to_float(number)`, `to_decimal(whole number)`, [`to_uint8(number)`](#small-numbers) and others like it, `copy(value)`, `sleep(Duration)`, `assert(condition)`,
`to_json(value)`, `from_json(json)`

The last two are for [JSON](#json-from-structs-and-back).

`assert` says what has to be true at this point. If it is not, that is a mistake in the program, which
[stops](#stopping) and shows the condition. It is always checked. For what can go wrong without a mistake, such as wrong input,
return a [Result](#option-and-result).

## Tasks

A task is a call that runs next to others:

```
fn load_page(id: Int) -> Result<Page, Problem> {
    scope {
        let user = spawn load_user(id)
        let orders = spawn load_orders(id)
        return Ok(Page { user: user.wait()?, orders: orders.wait()? })
    }
}
```

`spawn` stands before a call of a function or method, inside a `scope` in the same function. The task
belongs to the innermost scope. Any function can be called this way, except those that are part of the
language, such as `print`.

The arguments are evaluated first. A parameter that is only read gives the task the value as it was
at that moment, whatever happens to the variable later. A `take` parameter moves the value into the task.
A `mut` parameter is an error, as two tasks could change the same variable. The only thing that tasks
share is a [channel](#channels).

`spawn load_user(id)` gives a `Task<Result<User, Problem>>`, and one of a function without a result a `Task`.

| Method | Does |
|---|---|
| `wait()` | pauses until the task is done, and gives the result |
| `wait_at_most(duration)` | see [Time limits](#time-limits) |
| `cancel()` | stops the task and everything it has started, wherever they are |

- A Task has one owner, like a List, but cannot be copied. All three methods take it, so waiting twice, or for a
  task that was stopped, is an error. To wait for one in a List or Map, take it out with `remove` or `pop`. To wait for
  a whole List, see [Many tasks](#many-tasks).
- A Task stays in its scope. It cannot be returned from there or given to another task. A variable from
  outside of the scope that can hold a Task cannot be changed inside.
- A Task that gives a Result cannot be ignored. Use it, or write `let _ = spawn save()`.
- A task that is stopped cannot prevent or notice it, and its values are freed. What it has already done in the
  world outside stays done.

At its closing `}`, a scope waits for all its tasks. `return`, `?`, `break` and `continue` leave
the scope early, and stop the tasks that are left, with everything those have started. In the example, a
missing user means that the orders are no longer loaded. Either way, no task is left when the scope is.

An error that [stops the program](#stopping) does so in any task. The calls that are shown go on where
the task was started.

### Many tasks

```
fn load_users(ids: List<Int>) -> Result<List<User>, Problem> {
    scope limit 10 {
        var users: List<Task<Result<User, Problem>>> = []
        for id in ids { users.push(spawn load_user(id)) }
        return users.wait_all_ok()
    }
}
```

With `limit 10`, `spawn` waits while ten tasks of this scope are running. So a long List cannot flood a database, or
fill the memory with tasks.

- The limit is any Int. It is evaluated once, before the scope opens. One below 1 stops the program with R0020.
- Only the tasks of the scope itself count, and not those that they start.
- The arguments of the call are evaluated before it waits.
- If the tasks that are running need something that comes only after the next `spawn`, everything waits, and the program
  stops with R0017.
- `limit` has this meaning only after `scope`. Anywhere else, it is a name like any other.

| Method of a List of tasks | Gives |
|---|---|
| `wait_all()` | a List with all results, in the order of the tasks. Nothing if the tasks give nothing |
| `wait_all_ok()` | for tasks that give a Result: `Ok` with a List of all values, or the first `Err` in the order of the tasks |

Both take the List, as `wait` takes a Task. After an `Err`, `wait_all_ok` stops the tasks that come after that one. Which
error it gives does not depend on which came first, so it is the same in every run.

### Time limits

`sleep(duration)` pauses the task that calls it. With a duration of zero or less it does nothing.

`wait_at_most(duration)` waits for a task, but only for so long:

```
fn answer(id: Int) -> Result<Page, Problem> {
    scope {
        let page = spawn load_page(id)
        return match page.wait_at_most(Duration.seconds(2)) {
            Some(result) => result
            None => Err(Problem.TooSlow)
        }
    }
}
```

It gives the result as an Option. When the time is up it stops the task and gives `None`. For a task without a result it
gives a Bool: whether the task finished. The time counts from this call, not from the start of the task. If the task
is done already, a duration of zero is enough.

`load_page` and everything it started end after two seconds. None of these functions has to know about the limit.

With `cns run --now <time>` or `--seed <n>`, the clock stands still while any task can run. When all of them are waiting, it
jumps to the moment at which the next one goes on. So an hour of `sleep` is over at once, and
the times are the same in every run. The price is that calculating takes no time. A task that calculates without end is
never stopped by a time limit then; add `--budget` if that can happen.

### Channels

A channel hands values from one task to another:

```
fn pack(orders: Channel<Order>) {
    for order in orders { print("packed ${order.id}") }
}

fn pack_all(orders: List<Order>) {
    scope {
        let queue: Channel<Order> = Channel.new(100)
        for _ in 0..4 { spawn pack(queue) }
        for order in orders { queue.send(copy(order)) }
        queue.close()
    }
}
```

| | Does |
|---|---|
| `Channel.new(size)` | makes a channel with room for `size` values, at least 1. What it carries comes from the surroundings, as for `[]` |
| `send(value)` | gives the value away. Waits while the channel is full |
| `receive()` | takes out the oldest value, as an Option. Waits while the channel is empty, and gives `None` once it is also closed |
| `close()` | says that nothing more will be sent. Closing it again does nothing |
| `for value in channel { }` | receives until the channel is closed and empty |

- A Channel is never moved. All copies are the same channel, and it can go anywhere: to tasks, out of a scope,
  into a struct, or through another channel.
- Each value goes to one task, which owns it. To change a value from a loop, write `var mine = value`.
- Values from one sender arrive in the order in which it sent them. If several tasks wait for the same channel,
  the one that has waited longest is first.
- **The side that sends has to close the channel**, once all of its tasks are done. Without that, a loop over the
  channel never ends, and neither does the scope around it. If that leaves every task waiting, the program stops
  with R0017, and shows where each of them waits.
- Sending to a closed channel stops the program with R0018. That includes a task that was already waiting to
  send when the channel was closed, as its value would be lost.
- If a task is stopped, a value that it has received is gone with it. What is still in the channel goes to the others.
- A channel of Tasks is an error, and so is one whose values can contain a channel of the same type.
- `receive()` can be used without its result, except if that is a Result.

To wait for several things at once, let them all send to one channel, with an enum for what can happen.
This is also how tasks work on the same data: one of them owns it, and the others ask. In
`Take(String, Int, Channel<Int>)`, the channel is where the answer goes. `examples/warehouse.cns` does that.

### Order

With `cns run`, tasks take turns, and do not run at the same moment. A turn is over when the task has to wait, or after 1,000
calls, loop iterations and uses of channels, files and the network, so one that calculates for long does not hold up the others.
It is first come, first served. In a native program, they can also run at the same moment, see [Several cores](#several-cores).

What a task gives does not depend on the order, as long as it uses no channel that several tasks send to or receive
from, and no file that another one changes. What can depend on it is which task prints first, who gets a value, and which of two senders comes
first. `cns run --seed 42` lets them take turns in a random order, with turns of random length. The same
number always gives the same order, so a run can be repeated. The clock then starts at
2000-01-01T00:00:00Z, or at the time from `--now`.

### Several cores

A [native program](#native-programs) runs its tasks on all cores of the computer. Nothing has to be written for that, and nothing can be:
a task shares nothing that changes, so no two of them can change the same thing at the same moment. To make something faster, divide it into tasks:

```
fn main() {
    scope {
        var parts: List<Task<Int>> = []
        for i in 0..100 { parts.push(spawn count_primes(i * 10_000, (i + 1) * 10_000)) }
        var sum = 0
        for found in parts.wait_all() { sum += found }
        print("${sum} primes")
    }
}
```

- A single task does not get faster. One that starts others and waits for them needs no core meanwhile.
- It pays if a task calculates for about 10 µs or more, which is some 2,000 rounds of a short loop. Starting a task and waiting for it takes about 1 µs. So give each of them a part of a List, and not one element.
- What is true for [every order](#order) stays true. But if two tasks print, either can be first, and another one the next time. If a program must not do that, let one task print,
  or wait for the results in their order, as `wait_all()` does.
- `cns run`, `cns test` and `--seeds` use one core for a run, so each can be repeated. Whatever can happen on several cores is one of the orders that `--seeds` tries.
- `cancel()`, and the end of a `scope`, wait until a task has stopped on its core, which is at most a turn. After that, nothing is left of it, as before.
- Tasks that can get to [C](#calls-to-c) or [raw memory](#raw-memory) take turns on the first core, as `main` does then. The others run next to them. The compiler finds out by itself which ones those are, and
  `cns effects` shows why.
- If the memory reaches its limit, [R0010](#stopping) can come earlier than on one core, by at most 1 MB for each core.
- Each request to a [server](#http) is a task, so a server answers on all cores. Several tasks can read [files](#files) at the same moment, and whoever changes one is alone with
  that. While a task waits for a file, a query or a line of the input, the others go on.
- Programs [without a system](#programs-without-a-system) have one core.

On Linux, `taskset -c 0 ./program` gives a program only one core. Then its tasks take turns in the same order as with `cns run`.

### Finding mistakes in the order

Here, two tasks take the number out of a channel, which nobody else can do until it is back. But `buy` puts it back too
early, and calculates with what may be an old number:

```
fn get(stock: Channel<Int>) -> Int {
    return match stock.receive() { Some(count) => count, None => 0 }
}

fn buy(stock: Channel<Int>) {
    let count = get(stock)
    stock.send(count)      // should wait until the end
    get(stock)
    stock.send(count - 1)
}

fn main() {
    let stock: Channel<Int> = Channel.new(1)
    stock.send(10)
    scope { for _ in 0..2 { spawn buy(stock) } }
    assert(get(stock) == 8)
}
```

This works as long as the first task gets that far in one turn, which it normally does. `--seeds` tries many orders:

```
$ cns run --seeds 1000 stock.cns
[R0021] Stopped: `get(stock) == 8` is false
  in main (stock.cns:16:5)
This was seed 2. To repeat it, use --seed 2
```

`cns run --seeds 1000` tries the seeds 1 to 1000, up to the first one that stops the program, or after which its [exit code](#programs) is not 0. What the program prints is
only shown for that one. Without `assert`, this finds programs that get stuck, send to a closed channel, or
stop for any other reason, but not those that only give a wrong result.

- In a [test](#tests), this happens by itself.
- An order that no seed has shown can still exist, so this finds mistakes, but cannot prove that there are none. More seeds
  find rarer ones.
- A program that may go on forever needs `--budget`, or the search does not end either.
- Calculating takes no time with a seed. So this cannot find what goes wrong only because something is slow.

## HTTP

```
import std/http

struct Shop: http.Service {
    stock: Map<String, Int>

    fn answer(self, request: http.Request) -> http.Response {
        if request.is("GET", "/stock/_") { return self.count(request.part(1)) }
        return http.text(404, "there is nothing here")
    }

    fn count(self, item: String) -> http.Response {
        return match self.stock.get(item) {
            Some(count) => http.json(200, count)
            None => http.text(404, "we do not sell ${item}")
        }
    }
}

fn main() {
    match http.serve(8080, Shop { stock: ["tea": 10] }) {
        Ok(count) => print("answered ${count} requests")
        Err(message) => print("cannot start: ${message}")
    }
}
```

A service is a type with the trait `http.Service`. Its method `answer` gets a request and gives the response.
`http.serve(port, service)` waits for requests and answers them. Each gets a task of its own, so while one waits for
something, the others go on.

```
$ curl http://localhost:8080/stock/tea
10
```

Ctrl-C, or the signal `SIGTERM`, stops the service. It then takes no new requests, finishes those that it has, and
`http.serve` gives `Ok` with how many there were. The program goes on after that, and ends when `main` is done. A second
Ctrl-C ends it at once. If the service cannot start, for example because another program uses the port, `http.serve` gives
an `Err` that says why.

`self` cannot change in `answer`, as all requests use it at the same time. So data that changes has to be somewhere else:

- What has to be there the next time belongs in a [database](#databases). `examples/stock` does this. It can be killed at any
  moment without losing an order, and has tests.
- Anything else can belong to a task, and requests ask that one through a [channel](#channels), as in
  `examples/warehouse.cns`.

### Requests and responses

```
struct Request {
    method: String            // "GET"
    url: String               // "/stock/tea?unit=kg", or all of it when sending
    headers: List<Header>     // each with a `name` in small letters, and a `value`
    body: String              // empty if it is no text, see `bytes()`
}

struct Response {
    status: Int
    headers: List<Header>
    body: String              // the same
}
```

| For a request | Gives |
|---|---|
| `http.Request.new(method, url)` | a request without headers and body |
| `is(method, path)` | whether it is this method and path. `_` stands for any one part of the path that is not empty |
| `part(position)` | a part of the path: in `/stock/tea`, `part(0)` is `stock` and `part(1)` is `tea` |
| `query(name)` | what the URL has for this name behind the `?`, as an Option |
| `header(name)` | the first header with this name, as an Option. Capitals make no difference |
| `with_header(name, value)` | the request with this header instead of those with the same name |
| `with_json(value)` | the request with this body, and the header that says what it is |
| `bytes()` | the body as [Bytes](#bytes), whatever it is |
| `with_bytes(kind, bytes)` | the request with this body, and the header that says what it is, such as `image/png` |

| For a response | Gives |
|---|---|
| `http.text(status, text)` `http.json(status, value)` | a response with this body, and the header that says what it is |
| `http.bytes(status, kind, bytes)` | the same for an image or anything else that is no text: `http.bytes(200, "image/png", image)` |
| `http.Response.new(status)` | a response without a body |
| `is_ok()` | whether the status is from 200 to 299 |
| `header(name)` `with_header(name, value)` `bytes()` | the same as for a request |

- `http.json`, `http.post` and `with_json` take a Json and everything else with a [form in JSON](#json-from-structs-and-back),
  such as a List, or a struct with `ToJson`. `from_json(request.body.parse_json()?)?` reads a body.
- **A body that is no text** is an empty String in `body`, and `bytes()` has all of it. `bytes()` also works for a text. So a service that takes
  images uses only `bytes()`, and one that takes texts only `body`. If the program sets a `body` that is not empty, that one counts.
- If the header `content-type` says that the body is a text, such as `text/plain` or `application/json`, it has to be UTF-8. Otherwise, the server
  answers with a 400 by itself. With `curl`, a file needs `-H 'content-type: application/octet-stream'`, as `--data-binary` alone says
  that it is a form.
- A form with files in it, `multipart/form-data`, arrives as it was sent, and `cns` does not take it apart. In a browser, `fetch` sends a single file with
  `body: file`.
- `Request` and `Response` are made with `new` and the functions above, and not with `{ ... }`. All fields can be set afterwards.
- `part` and `query` give the text that is meant, so `caf%C3%A9` is `café`. In `is`, the path is written like that too. `/`
  is only a separator where it was sent as one.
- To send several headers with the same name, add them to the List `headers`.
- A program cannot set headers that say where a message ends or what happens to the connection, such as `content-length`,
  nor `host`.
- A `HEAD` request arrives as a `GET`, and its response goes out without the body.

### Errors and limits

An error in `answer`, or in a task that it started, ends only this request, and the client gets a 500. Why it happened goes to
stderr, with the request:

```
[R0002] Stopped: division by zero
  in Shop.average (shop.cns:14:20)
  in Shop.answer (shop.cns:5:33)
  in a task from main (shop.cns:24:11)
While answering GET /average. The server goes on
```

What comes after the `?` in the URL is left out, as it can contain passwords. In a simulated run, the error stops the program
like any other. The same goes for real runs if the budget is spent or the output cannot be written. Memory and nested calls
are limited for all tasks together. So a request that needs too much can make others fail, until it is stopped itself.

`http.serve_with(settings, service)` is for everything that `http.serve` decides itself:

```
var settings = http.Settings.new(8080)
settings.at_most = Duration.seconds(5)
let result = http.serve_with(settings, shop)
```

| Field | Default | Says |
|---|---|---|
| `port` | | where to listen |
| `host` | `"127.0.0.1"` | who can reach the service. The default is only this computer, `"0.0.0.0"` is everybody |
| `max_requests` | 1,000 | how many are answered at the same time. More have to wait |
| `max_body` | 1 MiB | how many bytes a body can have, up to 64 MiB |
| `at_most` | 30 seconds | how long a request can take, with the time it has to wait. After that its task is stopped, and the client gets a 503 |

The server answers some requests itself, and the service never sees them:

| Status | If the request |
|---|---|
| 400 | is not valid HTTP/1.1, does not say clearly where it ends, or has a body that should be a text and is not UTF-8 |
| 408 | takes longer than 10 seconds until its headers are there, or longer than `at_most` until all of it is |
| 413 | has a body that is larger than `max_body` |
| 431 | has more than 16 KiB before the body |
| 503 | has to wait too long, or there is not enough memory for it |

- There can be 10,000 connections, or as many as the system allows, see `ulimit -n`. One that has not been used for a minute is
  closed. If there are too many, the one that was not used for the longest time has to go.
- Requests and responses that are on their way can have 256 MiB together. Above that, others wait.
- When the service stops, clients have 5 seconds to send what they have begun, and to take the last responses.
- The server speaks HTTP/1.1 without TLS. For the internet, it belongs behind a proxy such as Caddy or nginx.

### Sending requests

```
fn price(item: String) -> Result<Decimal, String> {
    let url = "https://prices.example/items/${http.encode(item)}"
    let response = match http.get(url) {
        Ok(response) => response
        Err(error) => return Err("cannot ask for the price: ${error}")
    }
    if !response.is_ok() { return Err("the status was ${response.status}") }
    return match response.body.parse_decimal() {
        Some(price) => Ok(price)
        None => Err("this is not a price: ${response.body}")
    }
}
```

| Call | Sends |
|---|---|
| `http.get(url)` | a `GET`, and waits at most 30 seconds |
| `http.post(url, value)` | a `POST` with JSON, and waits as long |
| `http.send(request, at_most)` | any request, and waits at most this Duration |

All of them give a `Result<http.Response, http.Error>`. `http.encode(text)` makes a text fit for a part of a path, or for a
value behind the `?`.

```
enum Error {
    NotSent(String)      // the other side has not seen the request
    NoAnswer(String)     // it may have seen it, but there is no answer
    BadAnswer(String)    // the answer is no HTTP, too large, or says that it is a text and is none
}
```

The Strings say why, and the error has them as its text form. After `NotSent`, a request can be sent again. After
`NoAnswer`, nobody knows whether it did something. Any status is an `Ok`, also 404 and 500. From 500 on, the service has a
problem, and may have done something or not. `examples/stock` has a customer who orders something and deals with all of
these. [`--faults`](#requests-that-go-wrong) shows whether a program does.

- If the time is up, it is a `NotSent` as long as there was no connection, and a `NoAnswer` after that.
- A redirect is an answer like the others, with the new URL in the header `location`. It is not followed.
- For `https`, the other side needs a certificate for its name from somebody whom the system trusts. To trust others, such as
  those of one's own company, start the program with a file that has them in the variable `SSL_CERT_FILE`.
- Only `host` and the length of the body are added to the headers. Some services also want a `user-agent`.
- An answer can have a body of 64 MiB, and 64 KiB before that. If it is no text, `bytes()` has it.
- If the task that waits is stopped, so is the request. The other side may have seen it.
- Up to 10,000 requests can be on their way at once, or as many as the system allows. Others wait for them.
- Connections are kept for a while, for the next request to the same place. If one turns out to be closed by then, a request that
  only reads (`GET`, `HEAD` and `OPTIONS`) is sent again with a new one. All others are sent once.

### Simulated runs

With `--now`, `--seed` and `--seeds`, no port is opened, and nothing leaves the program. The network then consists of
the services that the program itself has started:

```
fn main() {
    scope {
        let server = spawn http.serve(8080, Shop { stock: ["tea": 10] })
        match http.get("http://localhost:8080/stock/tea") {
            Ok(response) => assert(response.body == "10")
            Err(_) => assert(false)
        }
        server.cancel()
    }
}
```

- Each request takes a millisecond to arrive. The clock moves only when all tasks wait, so the service is ready by then.
- With `settings.host = "prices.example"` and port 443, a service stands for `https://prices.example`. So a test can play
  the other side. A URL for which there is no service gives `NotSent`.
- `cns run --seeds 1000` tries many orders, and shows the first error in any service.

### Requests that go wrong

With `--faults`, one in ten requests in a simulated run goes wrong. This program tries again after each error:

```
fn pay() -> Bool {
    for i in 0..3 {
        match http.post("http://localhost:8080/payments", Json.Null) {
            Ok(_) => return true
            Err(_) => {}    // try again
        }
    }
    return false
}
```

A test with a bank that counts its payments works with every order. But if an answer gets lost, `pay` pays twice:

```
$ cns run --seeds 1000 --faults pay.cns
[R0021] Stopped: `count <= 1` is false
  in main (pay.cns:33:5)
This went wrong because of --faults:
  POST localhost:8080/payments, sent after 0s, arrives, but its answer gets lost
This was seed 27. To repeat it, use --seed 27 --faults
```

These can happen, all equally often. What takes longer does so by a millisecond up to about a minute:

| What goes wrong | The program gets | The service sees the request |
|---|---|---|
| There is no connection | `NotSent` | never |
| It takes long until there is one | the answer, or `NotSent` if the time is up | only if the program still waits |
| The connection breaks before the request arrives | `NoAnswer` | never |
| The connection breaks, but the request is on its way | `NoAnswer` | later |
| The request takes long | the answer, or `NoAnswer` if the time is up | later, even if nobody waits any more |
| The connection breaks before the answer is there | `NoAnswer` | yes |
| The answer takes long | the answer, or `NoAnswer` if the time is up | yes |

- `NoAnswer` alone does not say whether something was done. It does not help to ask the service either, as the request can
  still arrive after that. What helps is an id in the request, with which the service does the same thing only once.
  `examples/stock` works like this, and `src/shop_test.cns` tests it.
- A program that gives up after a few tries should be able to say that it does not know what happened.
- A test should wait a few minutes before it counts, as in `sleep(Duration.minutes(5))`. That takes no time here.
- `--faults` needs `--seed` or `--seeds`, as the seed decides what goes wrong. It also makes [calls to databases](#calls-that-go-wrong)
  fail, but never files.

## Databases

`import std/sql` is for databases. SQLite keeps a whole database in one file and needs no server. PostgreSQL and MySQL are
[servers](#databases-on-a-server), for larger services. The [design](databases.md) says what comes next.

```
import std/sql

struct Item: sql.Row {
    name: String
    count: Int
}

fn tables() -> List<Sql> {
    return [sql"create table items (name text primary key, count int not null) strict"]
}

fn sell(db: sql.Database, name: String) -> Result<Bool, sql.Error> {
    let sold = db.run(sql"update items set count = count - 1 where name = ${name} and count > 0")?
    return Ok(sold == 1)
}

fn work() -> Result<List<Item>, sql.Error> {
    let db = sql.open("shop.db", tables())?
    let _ = db.run(sql"insert into items values ('tea', 1) on conflict do update set count = 1")?
    print(sell(db, "tea")?)    // true
    print(sell(db, "tea")?)    // false
    return db.all(sql"select * from items order by name")
}
```

| Call | Gives |
|---|---|
| `sql.open(path, steps)` | the database in this file, which is made if it is not there |
| `sql.memory(steps)` | a new one, only for this program |
| `sql.connect(url, steps)` | one on a [server](#databases-on-a-server) with PostgreSQL or MySQL |
| `db.all(query)` | a List with all [rows](#rows) |
| `db.first(query)` | the first row, as an Option |
| `db.run(query)` | how many rows were added, changed or removed, for a query that gives none |
| `db.begin()` | a [transaction](#transactions), for several queries that belong together |

- All of them give a Result with a [`sql.Error`](#what-can-go-wrong).
- A query happens as a whole, or not at all. Between two of them, other tasks can change something. So `sell` looks at the
  count in the same query that changes it. If one query is not enough, it takes a [transaction](#transactions).
- A `sql.Database` can be copied and given to tasks, and is always the same database. It is closed when nobody has it any
  more.
- While a task waits for an answer, the others go on. If a task is stopped, so is its query.
- What got an `Ok` stays, see [Databases in real runs](#databases-in-real-runs).
- Whoever opens a database has the [effect](#effects) `sql`, with `sql.open` also `fs`, and with `sql.connect` also `net`. Queries
  only have `sql`.
- The functions are the same for all databases, but the queries are not. What is in `sql"..."` is for the one that gets it.

### Queries

`sql"..."` is a query, of the type `Sql`. What is in `${...}` goes to the database separately, as a value. So it cannot change
the query, whatever is in it:

```
let name = "'; drop table items; --"
db.all(sql"select * from items where name = ${name}")    // looks for an item with this name
db.all("select * from items where name = '${name}'")     // error: this is a String, not an Sql
```

There is no way to make an `Sql` out of a String. But one can be a part of another, and `+` joins two:

```
var query = sql"select * from items where count > ${least}"
if only_tea { query += sql" and name = 'tea'" }
let order = match by { Name => sql"name", Count => sql"count desc" }
db.all(sql"${query} order by ${order}")
```

- A value can be a number, Bool, String, Date, Time, Json, an enum with `sql.Row`, or an Option of these. `None` is
  `null`, and as always in SQL, `= ${None}` finds nothing. For that, there is `is ${value}`.
- A List of values stands for all of them, as in `where name in ${names}`. It can be empty.
- A value does not have quotes around it, and cannot be the name of a table or column.
- A query can have several lines and comments. Quotes and comments have to end in the `sql"..."` in which they start.

### Rows

A struct with `sql.Row` takes each field from the column with the same name. The query can give a column another name, as in
`select count(*) as total`. If there is only one column, a row can also be a value, as in
`let count: Option<Int> = db.first(sql"select count(*) from items")?`.

| Type | In SQLite | In PostgreSQL | In MySQL | When reading |
|---|---|---|---|---|
| Int | `int` | `bigint`, and the smaller ones | `bigint`, and the smaller ones | |
| [small whole numbers](#small-numbers), but no UInt64 | the same | the same | the same | a number that does not fit is an error |
| Float, Float32 | `real` | `float8`, `real` | `double`, `float` | an Int is fine too |
| String | `text` | `text`, and [some others](#postgresql) | `text`, `varchar`, and [some others](#mysql) | |
| [Bytes](#bytes) | `blob` | `bytea` | `blob`, `varbinary`, and the others like them | a text is an error |
| Bool | `int` | `boolean` | `boolean` | in SQLite and MySQL, 0 or 1 |
| Decimal | `text` with all digits | `numeric` | `decimal(20, 2)` | an Int is fine too, but not a Float, as this can have lost digits |
| Date | `text`, `2026-12-24` | `date` | `date` | |
| Time | `text`, `2026-12-24T09:30:00.000000Z` | `timestamptz` | `datetime(6)`, `timestamp(6)` | |
| Json | `text` | `jsonb`, `json` | `json` | |
| an enum with `sql.Row` | `text` with the name of the variant, or the one behind [`as`](#json-from-structs-and-back) | `text`, or an `enum` | `text`, `varchar`, or an `enum` | any other text is an error |
| `Option<T>` | `null`, or the value | the same | the same | |

- Columns for which there is no field are ignored. A field for which there is no column is an error, even if there are no rows.
- `null` is an error if the field is not an Option. For SQLite, the compiler finds [most of these](#checked-queries).
- For SQLite, a Decimal is a text, so it cannot add or compare them. For that, use whole cents in an `int`.
- The names behind `as` in a struct are only for JSON.
- A struct with `private` fields cannot be a row, and an enum with values cannot be in a column.
- All rows have to fit into the memory of the program. For large tables, use `limit`.

### Tables

`steps` lead to the tables that the program needs. The database remembers which it has had, in the table `cns_steps`. `open`
does the others, all or none, except in [MySQL](#mysql):

```
fn tables() -> List<Sql> {
    return [
        sql"create table items (name text primary key, count int not null) strict",
        sql"alter table items add column price text",    // came with the second version
    ]
}
```

- New steps go at the end. It is an error if one was changed that the database has had already, or if it has had more steps
  than the program knows.
- Each step is one query without `${...}` values.
- In SQLite, tables have to be `strict`. Otherwise, it puts a text into a column for numbers without a word.
- Foreign keys are checked. During the steps for SQLite, this happens at the end. So a step can remove a table to which others refer, if
  there is a new one with this name afterwards.

### Checked queries

The compiler carries out the steps in a database in memory, and asks SQLite about each query that is written in a call, or that a
[function puts together](#queries-in-several-parts). So a wrong name is found before the program runs:

```
$ cns check shop.cns
[E0801] Error: this query does not work: there is no column `cuont`
    ╭─[ shop.cns:13:52 ]
    │
 13 │     let sold = db.run(sql"update items set cuont = cuont - 1 where name = ${name} and count > 0")?
    │                                                    ──┬──
    │                                                      ╰──── did you mean `count`?
────╯
1 error
```

| Code | Mistake |
|---|---|
| `E0801` | the query does not work, for example because of a wrong table, column or function, its grammar, or two values for three columns |
| `E0802` | the rows do not fit: there is no column for a field, or two of them, or it has the wrong [type](#rows), or it can be `null` and the field is not an Option. Or a row with several columns should be a value |
| `E0803` | `run` for a query that gives rows, or `all` or `first` for one that gives none |
| `E0804` | a step does not work |
| `E0805` | a value does not fit into its column, such as a String into an `int` |

All commands that use a program do this, and an editor while typing. The database in memory is gone afterwards, and the one of the program is never opened.

- **Tables come from the steps.** If a query made a table, the compiler does not know it, and it is an error to use it. If other programs make some of the
  tables, a step can say what they look like: `create table if not exists users (...) strict` does nothing if they are there.
- The steps have to be the same in every run: a List, or what a function gives that has no [effects](#effects), such as `tables()`. They can also be in a `let`.
- If the program opens several databases, a query has to work with one of them. The compiler does not follow which one a function gets.
- In a project, `cns check` looks at the queries in all its files. Otherwise, those in the file of the program count, and in other files and packages the functions that it uses.

To find out about types and `null`, it also carries out each query, with a few rows that it makes up and that keep all rules of the tables. Some mistakes only show with
rows that are rare:

```
$ cns check shop.cns
[E0802] Error: `price` can be null here, but it is a Decimal
    ╭─[ shop.cns:10:19 ]
    │
 10 │     return db.all(sql"select * from items order by name")
    │                   ───────────────────┬──────────────────
    │                                      ╰──────────────────── the column `items.price` allows null
    │
    │ Help: make the field an `Option<Decimal>`, or the column `not null`
────╯
1 error
```

- **A column that allows `null` needs an Option**, also if it never is `null` so far. In a query that leaves these rows out, it does not: `where price is not null`.
- `sum(price)` is `null` if there are no rows. So is the other side of a `left join` if there is nothing for a row. `coalesce(sum(count), 0)` never is.
- **A String does not fit into an `int` column.** SQLite would take `"5"`, but not `"five"`. In `where count = ${name}`, it just finds nothing.
- An error is always something that the tables allow. If it depends on what is in them, the compiler says nothing: `case kind when 'a' then 1 end` is `null` for other
  kinds, but the program may know that there are none. It is the same for texts that should be a Date, a Time, JSON or the name of an enum.
- It does not find everything, as it only tries a few rows. What it misses is an error when the query runs, as before.

Some queries cannot be checked. This is no error, but `cns check` says so:

```
$ cns check shop.cns
no errors
not checked: 1 of 2 queries
    they depend on the run: shop.cns:18
```

- A query depends on the run if a part of it comes from a parameter or another function, or if there are 100 or more that can come out.
- For a database on a server, only a server can say what is right, so this needs [`--database`](#queries-for-a-server).
- `sql.open(path, [])` does not say which tables there are. A new database of `sql.memory([])` has none.
- It is the same if the steps depend on the run, or need too much time or memory. For real tables and a few thousand rows, there is enough.

If there is a List in a query, a wrong number of values is not found, as the List can have any. The [design](queries.md) says more about all this.

### Queries for a server

`cns` has no copy of PostgreSQL or MySQL in it. With `--database`, it asks a real one that is there for tests:

```
$ cns check --database postgres://postgres:secret@localhost:5432 shop.cns
[E0805] Error: a String does not fit here
    ╭─[ shop.cns:14:76 ]
    │
 14 │     let sold = db.run(sql"update items set count = count - 1 where count = ${name}")?
    │                                                                            ───┬───
    │                                                                               ╰───── PostgreSQL needs an `integer` here
    │
    │ Help: use a value of another type; if there is always a number in it, `${...}::integer` says so
────╯
1 error
```

It makes a new database there, carries out the steps, asks about each query, and removes the database again. The others there stay as they are. It never uses the server that
the program names. The user needs the same [rights](#with-a-server) as for simulated runs.

`cns test --database` does this too, before it runs the tests. `cns run`, `cns build` and editors do not check these queries. Without `--database`, `cns check` lists them as not checked.

**No query runs**, as it could do anything on that server. So less is known than for SQLite:

| | PostgreSQL | MySQL |
|---|---|---|
| Names, grammar, fields without a column, types of columns | yes | yes |
| A column that allows `null`, in a query without a condition | yes | yes |
| The same with `where`, `join`, `returning` or a view | no | no |
| `sum(price)`, `max(price)` and others like them, which are `null` without rows | yes | yes |
| `null` from a `left join` | no | yes, without a condition |
| A String where a number should be | yes | no |

If the server does not answer, that is an error too, and the exit code is 2.

### Queries in several parts

If a function puts a query together, the compiler goes through all ways that lead to the call. Each query that can come out has to be right:

```
fn find(db: sql.Database, only_tea: Bool, by: By) -> Result<List<Item>, sql.Error> {
    var query = sql"select * from items"
    if only_tea { query += sql" where name = 'tea'" }
    let order = match by { Name => sql"name", Count => sql"cuont desc" }
    return db.all(sql"${query} order by ${order}")
}
```

```
$ cns check shop.cns
[E0801] Error: this query does not work: there is no column `cuont`
    ╭─[ shop.cns:12:60 ]
    │
 12 │     let order = match by { Name => sql"name", Count => sql"cuont desc" }
    │                                                            ──┬──
    │                                                              ╰──── did you mean `count`?
 13 │     return db.all(sql"${query} order by ${order}")
    │                   ───────────────┬───────────────
    │                                  ╰───────────────── here, the query is `select * from items order by cuont desc`
────╯
1 error
```

- The same condition goes the same way each time, and variables such as `has_where` are followed. So this is right, although there are two `where`:

  ```
  if has_where { query += sql" and" } else { query += sql" where" }
  ```

- **The function has to work with all arguments.** With an empty List, this gives `insert into items values`, which is an error:

  ```
  var query = sql"insert into items values "
  for i, item in items {
      if i > 0 { query += sql", " }
      query += sql"(${item.name}, ${item.count})"
  }
  db.run(query)
  ```

  With `if items.len() == 0 { return Ok(0) }` before it, the compiler knows that there is one.
- **Loops** can go round not at all, once or twice, so a missing comma between two rows is found. What only goes wrong in the third round is not. If the
  number of rounds is written in the program, it is exactly this one, and from 21 on the query is not checked. As with a List in `${...}`, a wrong number of values does not count.
- Sometimes a query is wrong, but the compiler cannot say whether it ever comes out, as with `if is_big(count) { ... }` and `if count < 2 { ... }`. This is an error if one of
  its `sql"..."` is wrong each time. Otherwise, `cns check` lists it as not checked:

  ```
  not checked: 1 of 2 queries
      one way to put them together is wrong, if it can happen: shop.cns:18
  ```

### Transactions

Several queries can count as one. What a transaction does is only there for others after `commit`, and then all of it at once:

```
fn move_money(db: sql.Database, from: Int, to: Int, amount: Int) -> Result<Int, sql.Error> {
    let change = db.begin()?
    change.run(sql"update accounts set balance = balance + ${amount} where id = ${to}")?
    change.run(sql"update accounts set balance = balance - ${amount} where id = ${from}")?
    return change.commit()
}
```

If the second query fails, for example because no balance can be below 0, the `?` leaves the function. Then there was no `commit`,
so the first one has not happened either. The same goes for an early `return`, and if the task is stopped, such as after a
[time limit](#time-limits).

| Call | Gives |
|---|---|
| `change.all(query)`, `change.first(query)`, `change.run(query)` | the same as for a database, but also with what the transaction has changed so far |
| `change.commit()` | how many rows were added, changed or removed in all |

- **Use the transaction for everything that belongs to it,** also for reading. Something that was read before `begin` can be different by
  now. `--seeds` finds programs that do this, and those without a transaction.
- In SQLite, only one transaction at a time can change a database, and `begin` waits for its turn. So does everything else that
  changes something, but reading does not have to wait. On a server, many of them run
  [at the same time](#databases-on-a-server).
- **What a transaction has read is only certain after its `commit`,** also if it has changed nothing. Before that, it can have seen
  something that is not on the disk yet. So `commit` before telling others about it.
- Whoever has waited for 10 seconds gets `Again`, and nothing has happened. This is also what comes of using `db` for a change while the
  same task has a transaction, as that would have to wait for itself.
- So a transaction should be short. It is better to get a page from the network before `begin` than after it.
- After an error, everything is undone, and the transaction gives the same error for all that follows. It takes a new one to try again.
- A `sql.Transaction` has one owner, like a List, but cannot be copied. `commit` takes it, so it cannot be used afterwards.
- A function with a parameter `change: sql.Transaction` does a part of something larger. If it ends the transaction, it has to `take` it.
  So does a task that gets one.

Without a `commit`, a transaction does nothing. So it is an error if a function never commits one, and does not give it to somebody who
could:

```
fn delete(db: sql.Database, name: String) -> Result<Int, sql.Error> {
    let change = db.begin()?    // error: `change` is never committed
    return change.run(sql"delete from items where name = ${name}")
}
```

It is fine to commit only sometimes, for example after looking at what the queries gave.

### What can go wrong

| `sql.Error` | Means |
|---|---|
| `Exists(what)` | there is one already, where only one can be, such as `users.email` |
| `NotAllowed(why)` | another rule of the table forbids it |
| `Again(why)` | others were in the way, and trying again can help |
| `NotSent(why)` | there is no connection |
| `NoAnswer(why)` | the connection broke, and nobody knows whether it has happened |
| `Failed(why)` | anything else, such as a mistake in the query |

Only with `NoAnswer`, something can have happened. With SQLite, it means that the disk had an error, and the database cannot be used any
more until it is opened again. `NotSent` does not come from SQLite, except with [`--faults`](#calls-that-go-wrong). The texts never contain a value, as that could be a password.

A query cannot do what would get in the way of others: `begin` and `commit`, for which there are [transactions](#transactions),
`vacuum`, and `temp` tables. In SQLite, this includes `attach` and `pragma`s that change something, and on a server `set`, `listen`,
`copy`, `lock tables` and all else that is for one connection. Instead of `last_insert_rowid()` or `lastval()`, there is `returning`,
except in [MySQL](#mysql):

```
let id: Option<Int> = db.first(sql"insert into users (name) values (${name}) returning id")?
```

If the rows of such a query do not fit the type, there is an error, and the change is undone.

### Databases in real runs

**An `Ok` means that it is on the disk.** If the program is killed or the power fails right afterwards, it is still there. If a call has
no answer yet at that moment, all of it has happened or nothing. The next `sql.open` puts everything in order, and `cns` needs no other
command for that.

- Waiting for the disk takes some milliseconds. All commits that wait at the same time share this. So on a laptop, a single task can
  make 200 in a second, and 1,000 tasks together 2,600.
- Reading waits for the disk only if it can have seen something that is not there yet. Up to four queries that read can run at the same
  time, also while others change something.
- Other programs can use the same file. If one of them changes something, `begin` and `run` wait until that is over, for at most 10
  seconds.
- While a database is open, there are two more files next to it, `shop.db-wal` and `shop.db-shm`. They belong to it: a copy of `shop.db`
  alone can be without the last changes. The last program that closes the database removes them. If it was killed, they stay until the next
  time.
- A program cannot use the file of a database that it has open with [`File`](#files), nor one of those two. On many systems, that would
  let other programs destroy the database.
- The file has to be on this computer, and not in a folder of another one.
- `sql.memory` uses a file as well, in the folder for temporary files. It is gone when nobody has the database any more, and nobody waits
  for the disk.

### Databases on a server

`sql.connect(url, steps)` gives a database on a server with PostgreSQL or MySQL. The rest is the same as above:

```
fn main() {
    let url = match Env.get("DATABASE_URL") { Some(url) => url, None => return }
    match sql.connect(url, tables()) {
        Ok(db) => serve(db)
        Err(error) => print("cannot open the database: ${error}")
    }
}
```

The URL looks like `postgres://user:password@host:5432/database` or `mysql://user:password@host:3306/database`. In a name or password, `@` is written as `%40`, `/` as `%2F` and `%` as
`%25`. It has a password in it, so it should come from the [environment](#environment-variables). No error shows any part of it, except for
the names of the user, the host and the database.

**Transactions run at the same time,** and the result is always as if one ran after the other (`serializable`). If that is not possible, one of
them gets `Again`, and nothing of it has happened. With a server, this is common, so a program has to try again. Here, `try_to_buy` has
a transaction:

```
fn buy(db: sql.Database, order: Order) -> Result<Bool, sql.Error> {
    for _ in 0..10 {
        match try_to_buy(db, order) {
            Ok(sold) => return Ok(sold)
            Err(error) => match error { Again(_) => {}, _ => return Err(error) }
        }
    }
    return Err(sql.Error.Again("too many others want the same"))
}
```

A single query with `db.all`, `db.first` or `db.run` is repeated by itself, for up to 10 seconds. Only `insert ... returning` and the like can still
give an `Again`.

**Connections.** There are up to 10 for each URL, and all tasks share them. If all of them have something to do, others wait for up to 10 seconds.

- A transaction has one of them until it ends. A task that also uses `db` in the meantime needs a second one.
- If a connection has ended, for example because the server was started again, a new one takes its place, and the program does not notice.
- If it breaks while a query is on its way, the program gets `NotSent` if nothing can have happened, and `NoAnswer` if nobody knows. As the
  server only keeps what was committed, everything before the `commit` of a transaction is `NotSent`.
- A wrong user, password or database is `Failed`. If the server cannot be reached within 10 seconds, that is `NotSent`.
- If a task is stopped, the server stops its query.

**Who can listen.** A server on another computer needs TLS, with a certificate that is right for the host in the URL. Nothing turns
that off. On the same computer, it goes without. At the end of the URL, there can be:

| For PostgreSQL | For MySQL | |
|---|---|---|
| `?sslmode=require` | `?ssl-mode=required` | uses TLS on the same computer as well |
| `?sslrootcert=/path/to/file.pem` | `?ssl-ca=/path/to/file.pem` | trusts only those who are in this file, for a server with a certificate of your own |

If there are both, `&` is between them. If a server wants the password itself, it only gets it with TLS.

**Steps.** If several programs start at once, one of them does the steps, and the others wait for that. If it takes longer than 10 seconds,
they get `Again`.

**Simulated runs** need a server for tests, see [below](#with-a-server). With queries that SQLite knows as well, `sql.memory` does without one.

#### PostgreSQL

- A String acts like a text in quotes. So it also fits for a `uuid`, `inet` or `interval` and is checked there. Where PostgreSQL cannot
  tell what it should be, write `${name}::text`. The other types are sent as those in the [table](#rows).
- Columns of other types arrive as a String, such as `uuid`, `interval` or a list.
- A `timestamp` without a time zone does not say which moment is meant, so it cannot be a Time. Use `timestamptz` instead.
- Dates before the year 1 or after 9999, `infinity`, and a `numeric` that is `NaN` are errors.
- PostgreSQL cannot keep a text with the character `\0`.
- All steps are one transaction, so they cannot have `create index concurrently`.
- The password has to be kept as `scram-sha-256`, which is usual since PostgreSQL 14. Then the server also has to show that it knows
  the password. The older `md5` is an error.

#### MySQL

It has to be version 8.0.19 or newer. MariaDB has the same roots, but works in other ways by now, so it is an error.

**The id of a new row.** MySQL has no `returning`. Instead, ask for it in the same transaction. Without one, this is an error, as it could be
the id of another task:

```
fn add(db: sql.Database, name: String) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let _ = change.run(sql"insert into users (name) values (${name})")?
    let id: Option<Int> = change.first(sql"select last_insert_id()")?
    let _ = change.commit()?
    return Ok(match id { Some(id) => id, None => 0 })
}
```

**Tables cannot be undone.** Whatever is not about rows, such as `create table`, ends a transaction in MySQL. So it is an error in one, and each of
the `steps` counts on its own. If a program ends in the middle of such a step, nobody knows how far it got. Then `sql.connect` gives a
`Failed` until somebody has had a look at the database. It says what to do in `cns_steps` in either case, whether the step is done or
not. For steps that only change rows, this cannot happen.

**Texts.** Usually, MySQL finds that `'TEA' = 'tea'`, and that `'é' = 'e'`. This is also the case for a `primary key` or `unique`. For texts that
have to be the same, the table or the whole database says so:

```
sql"create table items (name varchar(100) primary key, count int not null) collate utf8mb4_0900_bin"
```

**Values.**

- A `datetime` has no time zone. Here it is always UTC. Without `(6)`, it is rounded to seconds, and a `decimal` without `(20, 2)` or the like
  to whole numbers.
- Columns with an `enum`, a `set` or a `time` arrive as a String. Those with bytes, such as `blob`, `binary` and `point`, arrive as Bytes.
- A `blob` has at most 64 KiB, and a `mediumblob` 16 MiB.
- In a query, a String is a text, and the other types are sent as those in the [table](#rows). A Decimal can have up to 30 digits after
  the point.
- A `bigint unsigned` that is too large for an Int can be read as a Decimal.
- In a `json`, the fields come back in another order, and `19.90` as `19.9`.
- `insert ... on duplicate key update` counts a row twice if it was there and has changed. An `update` counts all rows that it has found,
  also if they are the same as before.

**Queries.**

- The tables have to be `InnoDB`, which is usual. Others, such as `MyISAM`, cannot undo anything.
- `call`, `load data`, variables such as `@name`, `row_count()` and comments such as `/*! ... */` cannot be used.
- Whoever waits for something that is locked gets `Again` after 10 seconds. If a query needs both a table that somebody is changing and
  a row in it, it can wait for each of them.
- A query with its values has to fit into the `max_allowed_packet` of the server, usually 64 MB.

**The password** has to be kept as `caching_sha2_password`, which is usual since MySQL 8, or as `sha256_password`. The older
`mysql_native_password` is an error. Unlike PostgreSQL, MySQL does not show that it knows the password. On the same computer and
without TLS, somebody who has taken the place of the server could get the password. If this matters, use `?ssl-mode=required`.

### Databases in simulated runs

A program works with a copy of the database in a temporary folder. The real file stays as it is, also if other programs use
it at the same time, and `cns` says at the end that it would have changed. With `--seeds`, each seed starts with the same data.

- Each call takes a millisecond. Meanwhile, others can go on. If several wait for a transaction to end, the seed decides who is next.
- `random()`, `randomblob()`, `current_timestamp` and `'now'` in a query follow the seed and the clock of the run.
- What a query does counts for `--budget` too.

#### With a server

`cns` has no copy of PostgreSQL or MySQL in it. So for `sql.connect`, a simulated run needs a real server that is there for tests:

```
$ cns run --seeds 200 --database postgres://postgres:secret@localhost:5432 shop.cns
no seed from 1 to 200 stops the program
```

It never uses the server that the program names. For each URL in the program, a run makes a new database on the server for tests, and all of
them are gone afterwards. The other databases there stay as they are. Without `--database`, `sql.connect` gives `Failed`.

- Each call takes a millisecond, however long the server really needs. If a query has to wait for another transaction, `cns` notices
  that, and lets the others go on. When a transaction is over, the seed decides who is next.
- If transactions wait for each other in a circle, the last one of them gets an `Again` at once. After 10 seconds, whoever still waits gets one
  too. These are seconds of the simulated clock.
- `now()`, `current_timestamp` and the like follow the clock of the run, and `random()`, `rand()`, `gen_random_uuid()` and `uuid()` follow
  the seed, also as the default of a column. If `pgcrypto` or `uuid-ossp` make the ids, this only works for a superuser.
- What a server knows about itself is still different each time, such as the numbers of its transactions and connections.
- If something is wrong with the server, or a query takes longer than a minute, `cns` ends with an error of its own. This says nothing
  about the program.
- A run uses up to 10 connections for each database, and a few more. There is one server for all, so a program that needs both
  PostgreSQL and MySQL cannot run like this.
- What a query does does not count for `--budget`.

The user in the URL has to be able to make databases. For PostgreSQL, that is any superuser, or one with `createdb`. With MySQL, `root` can do it,
or somebody with these rights. Its `performance_schema` has to be on, as it usually is.

```
grant all on `cns\_run\_%`.* to tests;
grant select on performance_schema.* to tests;
```

All databases of `cns` have names that start with `cns_run_`. If it was killed, the next one with the same server removes what is left. Others on the
same computer can see the URL while it runs, so the password should not be one that matters.

A server for tests does not need to keep anything. In a container, this is one that has its data in memory:

```
podman run -d -p 127.0.0.1:5432:5432 -e POSTGRES_PASSWORD=secret --tmpfs /var/lib/postgresql/data \
    docker.io/library/postgres:16 -c fsync=off
podman run -d -p 127.0.0.1:3306:3306 -e MYSQL_ROOT_PASSWORD=secret --tmpfs /var/lib/mysql \
    docker.io/library/mysql:8.4 --skip-log-bin
```

#### Calls that go wrong

With `--faults`, one in twenty calls to a database goes wrong in a simulated run. This is the same for SQLite, PostgreSQL and MySQL, so a
program can be tested with `sql.memory` before it gets a server. This one tries again after each error:

```
fn pay(db: sql.Database) -> Bool {
    for _ in 0..3 {
        match db.run(sql"insert into payments values ('tea', 5)") {
            Ok(_) => return true
            Err(_) => {}    // try again
        }
    }
    return false
}
```

If an answer gets lost, it pays twice. A test that counts the payments finds this:

```
$ cns run --seeds 1000 --faults pay.cns
[R0021] Stopped: `count <= 1` is false
  in main (pay.cns:29:5)
This went wrong because of --faults:
  `insert into payments values ('tea', 5)`, sent after 0.002s, arrives, but its answer gets lost
This was seed 123. To repeat it, use --seed 123 --faults
```

These can happen. What takes longer does so by a millisecond up to about 8 seconds:

| What goes wrong | The program gets | It happens |
|---|---|---|
| There is no connection | `NotSent` | never |
| Others are in the way | `Again` | never |
| The answer takes long | the answer | yes |
| The connection breaks before the call arrives | `NoAnswer` | never |
| The connection breaks, but the call is on its way | `NoAnswer` | later |
| The connection breaks before the answer is there | `NoAnswer` | yes |

The last three only happen to `db.run` and `commit`, and to a query such as `insert ... returning`, which has a `commit` of its own. For
these, all six happen equally often, and for all others the first three do. After `NotSent` or `Again`, a transaction is undone, as after any
other error.

**After `Again` and `NotSent`, try again. After `NoAnswer`, find out first.** For that, a payment needs an id, and the transaction that adds
it looks whether it is there already. This one can be called as often as necessary:

```
fn try_to_pay(db: sql.Database, id: String) -> Result<Int, sql.Error> {
    let change = db.begin()?
    let known: Option<Int> = change.first(sql"select amount from payments where id = ${id}")?
    match known {
        Some(_) => {}    // an earlier try has worked
        None => { change.run(sql"insert into payments values (${id}, 5)")? }
    }
    return change.commit()
}
```

- It is not enough to look first and then pay without an id. The first payment can still be on its way, and arrive after that. With an id
  that is a `primary key` or `unique`, only one of the two can stay.
- If the time is up for a task, nobody knows either whether something has happened. The answer could have been late.
- A program that gives up after a few tries should be able to say that it does not know what happened.
- A test should wait a minute before it counts, as in `sleep(Duration.minutes(1))`, and has to ask again if counting itself goes wrong.
- `sql.open`, `sql.memory` and `sql.connect` do not fail this way, as a test can do nothing without its database.

## Stopping

These stop the program and show the active calls:

| Code | Cause |
|---|---|
| R0001 | A whole number or Duration out of range |
| R0002 | Division of a whole number or Decimal by zero |
| R0003 | Too many nested calls |
| R0004 | `to_int`, `to_uint8` or another one like it, of a number that does not fit |
| R0005 | String or Bytes longer than 64 MiB |
| R0006 | Budget from `--budget` spent, also by a query that takes too long |
| R0007 | Output could not be written |
| R0008 | No element at this position of a List or Array, or no byte at this one of Bytes |
| R0009 | Key missing from a Map |
| R0010 | Strings, Bytes, lists, arrays, maps, channels, [raw memory](#raw-memory), rows of a database and requests on their way need more memory than allowed: 1 GiB, or what `--memory` says |
| R0011 | No such positions in a String, Bytes or List for `slice` |
| R0012 | `split` or `replace` looking for an empty String |
| R0013 | Decimal result with too many digits |
| R0014 | Rounding to a number of digits that a Decimal cannot have |
| R0015 | `Date.new` of a day that does not exist |
| R0016 | Date or Time outside of the years 1 to 9999 |
| R0017 | Every task is waiting, and nothing can wake one. Often a channel that nobody closes |
| R0018 | `send` to a closed channel, or one that was closed while waiting to send |
| R0019 | More tasks at once than allowed: 100,000, or what `--tasks` says |
| R0020 | `Channel.new` with a size below 1, `scope limit` with a limit below 1, or less than 0 elements of [raw memory](#raw-memory) |
| R0021 | The condition of an `assert` is false |
| R0022 | A method, path, status or header that [HTTP](#http) does not have |
| R0023 | `to_json` of a Float that a Json cannot hold |
| R0024 | `?` in a [test](#tests), if there is an error or None |
| R0025 | An [exit code](#programs) that is not from 0 to 255 |
| R0026 | Moving [bits](#bits) by less than 0, or by more than there are |
| R0027 | A [call to C](#calls-to-c) or to [Godot](#calling-godot) in the VM or in a simulated run |
| R0028 | C gave a pointer to nothing, where the declaration says that something is there |
| R0029 | A String with a zero in it, which C would take for its end |
| R0030 | Waiting in a [function that C has called](#functions-that-c-calls) |
| R0031 | C called a function from another thread |
| R0032 | A [Pointer](#raw-memory) to the address 0, or to one that is too far away |
| R0033 | In the VM: using [raw memory](#raw-memory) that is not there, or was freed |
| R0034 | In the VM: reading raw memory that nobody has written |
| R0035 | In the VM: freeing something else than `raw.allocate` gave |
| R0036 | In the VM: a number in raw memory at an address that is no multiple of its size |
| R0037 | In a [program without a system](#programs-without-a-system): the processor has found an error, such as an address where there is no memory |
| R0038 | `bare.wait_for` for a line from which no [interrupt](#interrupts-and-ports) comes. They have the numbers 1 to 15, without 2 |
| R0039 | A second `bare.simulate` while the first one is still there |
| R0040 | A call of [JavaScript](#libraries-in-javascript) in a browser that has failed, or a number that one side cannot get from the other |
| R0041 | A call to an object of [Godot](#calling-godot) that somebody has removed |
| R0043 | `node.call("name")` and [the like](#what-can-be-anything) for a function that Godot does not find, or that takes other values |

R0042 stops nothing. Godot shows it if somebody uses a script in a way that does [not work](#what-a-script-cannot-do).

The limits on nested calls, on memory and on the budget count for all tasks together.

## Tests

A test says what has to be true, and does something to find out whether it is:

```
fn price(count: Int) -> Result<Int, String> {
    if count < 1 { return Err("nothing to pay") }
    return Ok(count * 3)
}

test "ten cost less than ten times one" {
    assert(price(10)? < price(1)? * 10)
}
```

```
$ cns test shop.cns
shop: ten cost less than ten times one ... stopped
[R0021] Stopped: `price(10)? < price(1)? * 10` is false
  in test "ten cost less than ten times one" (shop.cns:7:5)
To repeat it, use: cns test shop.cns "ten cost less than ten times one"

1 of 1 test was stopped
```

- A test stands next to functions, in any file, and can use all that is private there. `test` is only a special word in front of the name of one,
  so a function can also be called `test`.
- It has passed when its block ends. It has not if something [stops](#stopping) it, or if all its tasks wait forever.
- In a test, `?` works with every Option and Result. If there is no value, it stops the test and shows the error. Outside of tests, it only
  passes them on, to a caller that expects one.
- `cns run`, `cns build` and `cns effects` leave tests out, as if they were not there. `cns check` also checks them.
- Two tests in one file need different names.

| Command | Runs |
|---|---|
| `cns test` | all tests of the project in the current folder, but not those of packages that it uses |
| `cns test "pays twice"` | those with this in their name |
| `cns test src/orders.cns` | those in this file. A part of their name can come after it |

Each test is a [simulated run](#finding-mistakes-in-the-order) of its own, and is tried with the seeds 1 to 100. So it finds mistakes that
depend on the order of tasks, sleeping takes no time, and nothing real changes: files and databases are copies, and
requests only reach servers in the test itself.

```
fn put(numbers: Channel<Int>, n: Int) { numbers.send(n) }

test "one comes before two" {
    let numbers: Channel<Int> = Channel.new(2)
    scope {
        spawn put(numbers, 1)
        spawn put(numbers, 2)
    }
    assert(numbers.receive()? == 1)
}
```

```
$ cns test numbers.cns
numbers: one comes before two ... stopped with seed 2
[R0021] Stopped: `numbers.receive()? == 1` is false
  in test "one comes before two" (numbers.cns:9:5)
To repeat it, use: cns test --seed 2 numbers.cns "one comes before two"

1 of 1 test was stopped
```

- If the seed decides nothing, because there are no tasks and no random numbers from a database, one run is enough. So a test without them
  takes no longer than what it does.
- A test ends with the first seed that stops it. The others still run, on all cores, and are always shown in the same order.
- What a test prints is only shown if it was stopped, or with `--seed`.
- `--seeds 1000` tries more, and `--seed 2` only this one. `--budget`, `--memory` and `--database` work as for `cns run`.
- The exit code is 0 if all tests have passed, 1 if the code has errors, 2 if there is no such test, and 3 if a test was stopped.

A test can ask for [requests that go wrong](#requests-that-go-wrong), and for [calls to databases](#calls-that-go-wrong) that do:

```
test "nobody pays twice" with faults {
    ...
}
```

This is like `--faults`, and with 1,000 seeds, as mistakes of this kind are rarer. `examples/stock` has such a test. Most other tests expect that a request arrives, so there is no
option for all of them.

## Formatting

`cns fmt` puts spaces and empty lines where they are in all files, so that nobody has to think about them:

```
fn sum( numbers:List<Int> )->Int{
  var sum=0 // of all
  for n in numbers{ sum+=n } // one by one


  return sum
}
```

```
fn sum(numbers: List<Int>) -> Int {
    var sum = 0                   // of all
    for n in numbers { sum += n } // one by one

    return sum
}
```

- Line breaks stay where they are. It never joins two lines, and never breaks one.
- Each level gets four spaces. Operators have a space on both sides, and a comma has one behind it.
- Of several empty lines in a row, one is left.
- What a comment, a String or `sql"..."` says never changes. If lines that follow each other have comments at their ends, these start in the same
  column.
- A file with a mistake in its grammar stays as it is, and the mistake is shown.

| Command | Does |
|---|---|
| `cns fmt` | formats all files in `src` of the project in the current folder |
| `cns fmt orders.cns` | formats only this one |
| `cns fmt --check` | changes nothing, but names the files that are not formatted. The exit code is 1 if there are any |

There are no options, so that all programs look the same.

## In an editor

The [extension for VS Code](../editors/vscode/README.md) has colours, shows mistakes while you type, formats when you save, and runs a test with a click.

Other editors can do most of this too, if they know the Language Server Protocol. They have to start `cns lsp` for `.cns` files, and talk to it
over its input and output. It shows the mistakes of `cns check` for the whole project, with what is not saved yet, and formats. Nobody has to start it by hand.

## Native programs

```
$ cns build --native game.cns
wrote game
$ ./game
```

This makes a program that needs no `cns`. It calculates 10 to 30 times as fast as with `cns run`, and is 2 to 6 times as fast with Strings,
maps and tasks. A service that mostly asks a database answers about a third more requests. It needs a C compiler: `cc`, or the one that the
variable `CC` names. With `CC="zig cc"`, that is [Zig](https://ziglang.org), which is Clang and brings all that it needs. On Windows, it is
[always Zig](#cns-on-windows).

The C compiler takes most of the time. So each file of the source becomes a file of C, and `cns` keeps what the compiler makes from
it. The next time, only files that changed are compiled again. All of this is in `~/.cache/cns`, or in `$XDG_CACHE_HOME/cns` if that is
set, and on Windows in `%LOCALAPPDATA%\cns`. What nobody has used for 30 days is removed, and you can delete the folder at any time.

`cns build --c folder` only writes the C, for example to look at it. The folder should be empty before. This makes a
program from it:

```
$ cc -w -O2 -fexceptions -fwrapv -fno-strict-aliasing -ffp-contract=off folder/*.c folder/cns_runtime.o -lm -Wl,--gc-sections -o game
```

Without `--gc-sections`, every program would contain what it needs for HTTP and databases, which is 6 MB.

A native program does the same as `cns run`, with the same output, the same reports and the same exit codes. Only this
is different:

- There can be as many nested calls as fit in 256 MB, which is millions of small ones. In a task that `spawn` started, it is 1 MB, which is
  about 10,000. Then it is R0003 too.
- The limits for memory and tasks are a part of the program, as in `cns build --native --memory 100 --tasks 500`. What counts is the memory
  that is really used, so R0010 can come a little earlier or later than with `cns run`.
- Each task takes at least 6 KB, which does not count for R0010. So 100,000 of them that wait take 600 MB, and 80 MB with `cns run`.
- `--seed`, `--budget` and the other options of `run` do not exist. Look for mistakes with `cns run`.
- It can [call C](#calls-to-c).

`cns run --native game.cns` makes such a program and starts it at once, also with arguments: `cns run --native game.cns -- fast`. This is for trying a program while you
write it. The C compiler gets less time to make it fast, so it is ready sooner, but a loop can take twice as long as with `cns build --native`. If nothing has changed since the last time,
it starts right away.

Tasks run on [all cores](#several-cores), so they can print in another order than with `cns run`. With one core, they take turns in the same order. In a program that
starts tasks, short loops can take up to twice as long, because they count their rounds for that.

HTTP and databases are inside of the program too, so a service is a single file. Requests, errors in them and the end by Ctrl-C are as
[described above](#http), and so are [databases](#databases).

Native programs can be made on Linux, for a processor by Intel or AMD or one of the ARM family with 64 bits. Without `--for`, it is always the one
that `cns` itself runs on. On others, a program that uses tasks, HTTP, databases or the input is an error:

```
[E0701] Error: native programs cannot use tasks, HTTP, databases or the input on this processor yet
```

Functions that the program never calls do not count. A debugger such as `gdb` shows the lines of the `.cns` files.

### For other systems

```
$ cns build --native --for linux-arm64 game.cns
wrote game
```

Without `--for`, a program is for this computer. It may not start on another one with an older Linux, and never on one with another kind of processor. With `--for`, it does the same there as here:

| `--for` | Starts on |
|---|---|
| `linux-x86_64` | Linux with a processor by Intel or AMD |
| `linux-arm64` | Linux with an ARM processor and a system of 64 bits, such as a Raspberry Pi from version 3 on |
| `macos-arm64` | macOS from version 11 on, with a processor by Apple, which new Macs have since the end of 2020 |
| `android-arm64` | [Android](#on-android) from version 10 on, with a system of 64 bits. It can also be [an app](#apps-on-android) |
| `windows-x86_64` | [Windows](#on-windows) from version 10 on, with a processor by Intel or AMD. It can also be [an app](#apps-on-windows) |
| `web` | [browsers](#in-a-browser), as a page |

Those for Linux need version 2.28 of the C library glibc or a newer one, which every usual Linux since the end of 2018 has. `ldd --version` shows it. Alpine has another C library, so they do
not start there. Use `--for` for all programs that you pass on, also if they are for the same kind of computer.

If somebody loads a program for macOS with a browser, they have to allow it under "Privacy & Security" in the settings before it starts. This is so for every program whose author Apple does not know.

- **It needs [Zig](https://ziglang.org/download),** whose `zig cc` is a C compiler for all of these systems. `cns` was tried with version 0.17.1. It is found if `zig` starts it. The first program for each
  system takes about half a minute longer, as Zig prepares the C library then. For Windows, it can be two minutes.
- **It needs a file for the system,** such as `systems/linux-arm64.a.gz` next to `cns`, and for Android also the folder `systems/android`. Those for all systems are in one more archive, `cns-...-systems.tar.gz`, which is where `cns` comes from. It has to be from exactly the same version. If the file is missing,
  the error has the command that unpacks the archive. If you have built `cns` yourself, `release/system.sh linux-arm64` makes the file, and `python3 release/android.py` loads the folder.
- If `CC` names another compiler, `cns` takes that, such as `CC=aarch64-linux-gnu-gcc`. It is an error if that makes programs for something else. Which Linux they need is up to this compiler.
- It cannot be used with `cns run`, or for a [program without a system](#programs-without-a-system).

If the program calls a [library in C](#calls-to-c), this has to be for the other system too, and those on this computer are only for this one. `--libraries` names a folder that has it:

```
$ cns build --native --for linux-arm64 --libraries sdl/arm64 game.cns
```

- **The folder has files such as `libSDL3.so.0`,** as they are on a computer with that system. There, `/sbin/ldconfig -p` shows where they are. If one is only a link, copy the file that it leads to.
  If this computer has that system too, its own folder is fine, as in `--libraries /lib64`. For macOS, the files have names such as `libSDL3.0.dylib`, and Homebrew has them in `/opt/homebrew/lib`.
  For Android, they only come from whoever makes the library, mostly in a folder with the name `arm64-v8a`.
- If a library is missing, or is for something else, an error names it and says what it is for. `"c"`, `"m"` and [C files](#calls-to-c) of the project need no folder.
- **For `web`, the folder has files [in JavaScript](#libraries-in-javascript),** such as `SDL3.js`. That one comes with `cns`, so a game mostly needs no folder there.
- **The library also has to be there where the program runs:** installed, or in a folder that the variable `LD_LIBRARY_PATH` names. It can need a newer Linux than the program does. Only one such as `libSDL3.a` becomes
  a part of the program. On macOS, the library says itself where programs look for it. For one by Homebrew, that is a folder in `/opt/homebrew`. For Windows, `cns` puts it [next to the program](#on-windows).

### On Android

```
$ cns build --native --for android-arm64 hello.cns
wrote hello
```

This is a program without a window, for trying things out on a phone, a tablet or a TV. With `[app]` in `common.toml`, it is [an app](#apps-on-android) instead. Google's `adb` puts the program on the phone and starts it, once "USB debugging" is on in the
[settings for developers](https://developer.android.com/studio/debug/dev-options):

```
$ adb push hello /data/local/tmp
$ adb shell /data/local/tmp/hello
```

Tasks, files, databases and HTTP do the same there as on Linux. Only this is different:

- **A program can write into few folders.** With `adb`, `/data/local/tmp` is one of them. So go there first, as in `adb shell "cd /data/local/tmp && ./hello"`, if the program names its files without a folder.
- **For HTTPS, it trusts what the phone trusts,** except for certificates that somebody has added in the settings.
- **The libraries `"c"`, `"m"`, `"dl"` and `"log"` need no folder.** The last one is only on Android: its `__android_log_write` writes into the log, which `adb logcat` shows. Some phones only keep errors, which have level 6.
- `CC` can name the compiler in Google's [NDK](https://developer.android.com/ndk/downloads), such as `CC=aarch64-linux-android29-clang`. Then `cns` needs neither Zig nor the folder. Nobody has tried this with the real one yet.

### On Windows

```
$ cns build --native --for windows-x86_64 hello.cns
wrote hello.exe
```

This is a program for the console. With `[app]` in `common.toml`, it is [an app](#apps-on-windows) instead. It only needs what every Windows has, so this one file is all that somebody else has to get. If it comes out of a browser, Windows warns about it, as it does not know who has made it.
"More info" and then "Run anyway" start it.

Tasks, files, databases and HTTP do the same there as on Linux. Only this is different:

- **A library goes with the program,** as Windows looks for it in the same folder. `cns` copies it from the folder that `--libraries` names, and also those from there that it needs itself:

```
$ cns build --native --for windows-x86_64 --libraries sqlite/x64 notes.cns
wrote notes.exe
wrote sqlite3.dll
```

- **[SDL 3](https://www.libsdl.org) comes with `cns`,** so `"SDL3"` needs no folder. If the folder has another version of it, that one is taken.
- The file of a library `"png16"` can be called `png16.dll`, `libpng16.dll` or `libpng16-16.dll`. Some have quite another name there, such as `zlib1.dll` for `"z"`. Then give a copy of it the name `z.dll`. Next to the program, it is called `zlib1.dll` again, as the library says its name itself.
- **Some libraries of Windows need no folder:** `"c"` and `"m"`, and `"kernel32"`, `"user32"`, `"gdi32"`, `"advapi32"`, `"shell32"`, `"ole32"`, `"oleaut32"`, `"comdlg32"`, `"comctl32"`, `"ws2_32"`, `"winmm"`, `"opengl32"`, `"d3d11"` and `"dxgi"`.
- **A `long` in C has 32 bits there,** and not 64. So it is an Int32, and an `unsigned long` a UInt32. Addresses and `size_t` have 64 bits, as elsewhere.
- **Names of files do not tell capital letters from small ones,** and neither do those of variables for `Env.get`. Both `/` and `\` can be between folders. A name cannot have any of `<>:"|?*` in it, and not be `con`, `nul` or a few others.
- **Ctrl-C and closing the console both end a service in order.** If the console is closed, Windows only waits for a few seconds.
- If an error has the words of the system in it, those are by Windows, in the language of whoever uses it.
- It always needs Zig, so `CC` cannot name another compiler.

### `cns` on Windows

`cns` itself also runs on Windows from version 10 on, with a processor by Intel or AMD, and does the same there. Only this is different:

- **A native program needs [Zig](https://ziglang.org/download).** `cns build --native` makes the same program as `--for windows-x86_64` does elsewhere, so all that is [above](#on-windows) is true for it. The first one can take some minutes, as Zig prepares the C library then.
- **Libraries need a folder,** as Windows has no place where all of them are. `--libraries` names it, also for `cns run --native`. SDL 3 needs none.
- **Capital letters in an `import` count,** although Windows does not tell them from small ones. Otherwise, the program would not work on Linux.
- **Messages have `/` between folders,** as an `import` does. In a command, you can also write `\`.
- Editors on Windows can end a line with two characters instead of one. That changes nothing, also not in a [query](#queries) with several lines.
- A program [without a system](#programs-without-a-system) can only be built on Linux.

### In a browser

```
$ cns build --native --for web game.cns
wrote game-web/index.html
```

This page runs the program. Open it from the disk, or put the folder to where your website is. The program is a part of this one file, as text. So the page loads nothing else. It has between 100 and 300 KB for a small program.
Every browser since 2018 can run it. It mostly takes two to three times as long as a native program, which is still 3 to 10 times as fast as `cns run`.

The program does the same there. Only this is different:

- **What it prints is on the page,** and in the console of the browser. The page has the last 1000 lines. If the program stops because of an error, the report is there too, in red.
- **There are no files, no databases and no HTTP.** If `main` can get to one of them, that is an error of the compiler, which shows the way there:

```
[E0603] Error: a program in a browser cannot use files
   ╭─[ game.cns:7:11 ]
   │
 7 │     match File.write("score.txt", "${score}") {
   │           ─────────────────┬─────────────────
   │                            ╰─────────────────── this leads to `File.write`
   │
   │ Help: the way there is `main > File.write`; a program for a system can, which is one without `--for web`
```

- **Arguments come from the address.** `index.html?fast&level%202` starts the program as `game fast "level 2"`. A page has no environment variables, and nobody types into it, so `Env.get` and `Input.line` give `None`.
- **While the program calculates, the page stands still:** nobody can scroll, and new lines do not show up. The page has its turn when the program waits. If the program starts any [tasks](#tasks), it also has one about 100 times a second, whatever they do. So start what takes long with `spawn`.
- **Tasks run on one core,** and take turns in the same order as with `cns run`.
- There can be about 10,000 nested calls of small functions, and more in some browsers. Then it is R0003 as usual. A program can use at most 4 GB of memory.
- **C files can be a part of it,** and so can what the [libraries](#calls-to-c) `"c"` and `"m"` calculate. But there is no system, so C cannot use files, the clock or `printf`. And an address, a `size_t` and a `long` in C have 32 bits there. If a function has other types because of that,
  such as `strlen`, it is E0702. In structs, the compiler cannot see it: one with an address in it needs a UInt32 there, and not a UInt64.
- **All other libraries are [in JavaScript](#libraries-in-javascript).** That is how a program gets a window.

### Windows in a browser

A game that uses [SDL 3](https://www.libsdl.org) also runs as a page, from the same source: `examples/blocks` does. The window fills the page. It keeps its shape, and is as large as it can be. Keys, the mouse, fingers and
the remote control of a TV come as events, in the same way as with the real SDL.

- **The loop of a game has to `sleep` once for each picture.** Otherwise the page never has its turn, so nobody sees a picture, and no key arrives. `SDL_Delay`, `SDL_WaitEvent` and waiting for the screen with `SDL_SetRenderVSync` do not exist
  there, as a page must not wait in JavaScript.
- **While nobody sees the page, the program waits,** for example if another tab is in front. A game should not make up for all of this time at once.
- A window with the hint `SDL_VIDEO_DRIVER` set to `dummy` is not shown, as everywhere. A file by `SDL_SaveBMP` is a download.
- There is one window, and no sound. Boxes and letters are the same as by the real SDL, dot by dot, if they start and end at whole dots. These functions are there: `SDL_Init`, `SDL_Quit`, `SDL_GetError`, `SDL_GetPlatform` (it is `Web`), `SDL_SetHint`, `SDL_GetTicks`, `SDL_GetTicksNS`, `SDL_PollEvent`,
  `SDL_ConvertEventToRenderCoordinates`, `SDL_CreateWindow`, `SDL_CreateRenderer`, `SDL_CreateWindowAndRenderer`, `SDL_DestroyWindow`, `SDL_DestroyRenderer`, `SDL_SetWindowTitle`, `SDL_GetWindowSize`, `SDL_SetRenderLogicalPresentation`, `SDL_SetRenderScale`, `SDL_SetRenderDrawColor`,
  `SDL_SetRenderDrawBlendMode`, `SDL_RenderClear`, `SDL_RenderFillRect`, `SDL_RenderFillRects`, `SDL_RenderDebugText`, `SDL_RenderPresent`, `SDL_RenderReadPixels`, `SDL_SaveBMP` and `SDL_DestroySurface`. If a program calls another one, it is an error when it is built. Whoever needs more
  can add it to [a copy](#libraries-in-javascript) of `SDL3.js`.

### Apps

An app has a name and an icon, and nobody looks at what it prints. A few lines in [`common.toml`](#commontoml) make one out of a program:

```
[app]
title = "Blocks"
id = "org.example.blocks"
icon = "icon.png"
```

| | |
|---|---|
| `title` | what people see, up to 50 characters |
| `id` | what no other app in the world has: names out of `a` to `z` and digits, with a `.` between them. Mostly, it is an address on the web that belongs to you, turned around. Never change it, as it says that a new version is still the same app |
| `icon` | a PNG file with a square picture, from 256 to 1024 dots wide. Its path starts at the folder of `common.toml` |

The version is the one under `[package]`, or 0.1.0 if there is none. That of an app can be `255.255.65535` at most.

On Linux and macOS, this changes nothing. For Windows, it makes [a program with an icon and without a console](#apps-on-windows), and for Android [an app that one can install](#apps-on-android). For a browser, it makes a page that only has the window, and some files next to it:

```
$ cns build --native --for web
wrote blocks-web/index.html
wrote blocks-web/config.xml
wrote blocks-web/appinfo.json
wrote blocks-web/icon.png
wrote blocks-web/icon-80.png
wrote blocks-web/icon-130.png
```

- **What the program prints is only in the console of the browser.** An error is on the page too.
- **After the end, the page has a button to start it again.** On a TV, the app is closed instead, unless there was an error. Then there is a button for that, so that one can read it first.
- **For a phone, only the page and its icon count.** Put the folder to where your website is, and send somebody the link. In the menu of the browser, they can add the page to the start screen.
- **Use keys that all have.** A phone has no keyboard, and a remote control has four arrows, OK, and Back. OK comes as the scancode 40 like Enter, and Back as 282. `examples/blocks` shows one way to play with a finger.

### Apps on Windows

With [`[app]`](#apps), a program looks like others there:

```
$ cns build --native --for windows-x86_64
wrote blocks.exe
wrote SDL3.dll
```

To pass it on, put all of these files into one zip file. Whoever gets it has to unpack that first, as Windows otherwise only takes the program out of it, and not the library. Then a click on `blocks.exe` starts it.

- **The file and the window have the icon,** and the list of running programs has the title. "Properties" shows the version.
- **No console opens,** so nobody sees what the app prints. In a terminal, it is there. But that does not wait for the app, and already asks for the next command. `blocks | more` waits.
- **If an error ends the app, a small window says why,** with the same report as elsewhere, or with what `main` gives as `Err`. It has the end of what the app has written to stderr, which is 30 lines at most. If somebody can read that in a terminal or a file, there is no window.
- **The app starts in the folder with its file** if somebody clicks on it. So `File.write("score.txt", ...)` puts a file next to it.

### Apps on Android

With [`[app]`](#apps), `--for android-arm64` makes one file with all that a phone, a tablet or a TV needs. Android has to be version 10 or newer, with 64 bits.

```
$ cns build --native --for android-arm64
made a key for your apps: /home/me/.config/cns/android.pem
Keep a copy of it. A phone only takes a new version of an app if it is signed with the same key.
wrote blocks.apk
$ adb install -r blocks.apk
```

Without `adb`, send the file to the phone and tap on it there. Android asks once whether that is allowed.

- **[SDL 3](https://www.libsdl.org) is in every app,** and the program does not need `--libraries` for it. All other libraries from that folder that the program names with `extern` go into the app too. If such a library needs another one, name that as well.
- **The key is yours.** `cns` makes it with the first app, and signs all later ones with it. Without it, nobody can make a new version of an app that others have. Whoever has it can make one in your name. So do not put it into the project.
- **What the program prints is in the log of the phone,** and an error too. `adb logcat -s blocks` shows it, with the last part of `id` as the name. Some phones only keep errors. `adb shell setprop log.tag.blocks V` shows the rest, until the phone starts again.
- **The app has a folder of its own,** and starts there. `File.write("score.txt", ...)` puts a file into it that no other app can see. It goes away with the app.
- **An app that uses the network says so to Android.** `cns` sees that in the program, so there is nothing to write down for it. If only a library in C uses it, `cns` cannot see that.
- **If somebody leaves the app, SDL lets the program wait** in the next call for a picture or an event. Android may also end it then without a word. So write down what should not get lost.
- **The app ends when `main` does.** The Back key comes as the scancode 282, as on a remote control. A game should end then.
- **The app goes on if something around it changes,** for example if somebody turns the phone, shares the screen with another app, or connects a keyboard. The window can have another size then. `SDL_SetRenderLogicalPresentation` makes the picture fit again by itself.
- For the whole screen, without the time and the battery above it, open the window with `SDL_WINDOW_FULLSCREEN`. `examples/blocks` does that if `SDL_GetPlatform()` is `Android`.

There are no `Env.args()`, and `Input.line()` gives `None`. Google's shop wants another form of such a file, which `cns` does not make.

### Apps on a TV

TVs by Samsung and LG run such a folder as an app. Each looks at one of the other files: `config.xml` is for Samsung, and `appinfo.json` for LG. Samsung [says](https://developer.samsung.com/smarttv/develop/extension-libraries/webassembly/overview.html) that its TVs
since 2020 can run WebAssembly. LG does not say it for any. Nobody has tried `cns` on a TV yet.

To put one on your own TV, both want an account, their tools on your computer, and that you allow it on the TV. The computer and the TV have to be in the same network.

**Samsung:**

1. Install [Tizen Studio](https://developer.samsung.com/smarttv/develop/getting-started/setting-up-sdk/installing-tv-sdk.html) with the extension for TVs. Its Certificate Manager makes a certificate profile, here `me`, for which it asks for the account.
2. On the TV, open "Apps" and there the settings, type `12345`, switch "Developer mode" on, and enter the IP address of your computer. Then [start the TV again](https://developer.samsung.com/smarttv/develop/getting-started/using-sdk/tv-device.html).
3. `sdb devices` shows the number of the TV after `sdb connect` with its address. The last line needs the `id` of `tizen:application`, which is in `config.xml`.

```
sdb connect 192.168.0.20
tizen package -t wgt -s me -- blocks-web
tizen install -s 192.168.0.20:26101 --name Blocks.wgt -- blocks-web
tizen run -s 192.168.0.20:26101 -p AbCdEfGhIj.blocks
```

**LG:**

1. Install the [tools for webOS](https://webostv.developer.lge.com/develop/tools/cli-installation): `npm install -g @webos-tools/cli`.
2. On the TV, install the app [Developer Mode](https://webostv.developer.lge.com/develop/getting-started/developer-mode-app), sign in, switch it on, and click "Key Server".
3. `ares-setup-device` asks for the address of the TV, here named `tv`. The port is 9922, and the user `prisoner`. The next line wants what the TV shows as the passphrase.

```
ares-novacom --device tv --getkey
ares-package --no-minify blocks-web
ares-install --device tv org.example.blocks_0.1.0_all.ipk
ares-launch --device tv org.example.blocks
```

## Games with Godot

[Godot](https://godotengine.org) is an engine for games in 3D and 2D. It draws, and it has physics, sound, animations and an editor in which one builds the world with the mouse. It is free, also for games that are sold.
What the things in this world do is written in scripts, and these can be in cns-lang:

```
$ cns new --godot island
$ cd island
$ cns run --native
```

This is a small game: somebody walks over a meadow with W, A, S and D, the arrow keys or a gamepad.

- **It needs Godot 4.8 or a newer one,** which is [one file](https://godotengine.org/download). If it does not start with `godot`, the variable `GODOT` names it, as in `GODOT=~/Downloads/Godot_v4.8-stable_linux.x86_64`. That can also be a command, such as
  `flatpak run org.godotengine.Godot`.
- **It needs a C compiler,** as every [native program](#native-programs).
- **`[godot]` in [`common.toml`](#commontoml) makes it a project for Godot.** Such a program has no `main`, as Godot starts the game. If there is a game already, put a `common.toml` and the folder `src` next to its `project.godot`. What is written in Godot's own language can stay.

### Scripts

The world of a game is a tree of nodes: a lamp, a stone, a player. A struct with the trait `godot.Script` is a new kind of node:

```
import godot

struct Player: godot.Script {
    node: godot.CharacterBody3D
    speed: Float
    private fall: Float

    fn new(node: godot.CharacterBody3D) -> Player {
        return Player { node: node, speed: 5.0, fall: 0.0 }
    }

    fn physics_process(mut self, seconds: Float) {
        let way = godot.Input.get_vector("left", "right", "forward", "back")
        self.fall = if self.node.is_on_floor() { 0.0 } else { self.fall - 9.8 * seconds }
        self.node.set_velocity(Vector3.new(way.x * self.speed, self.fall, way.y * self.speed))
        let _ = self.node.move_and_slide()
    }
}
```

Godot's editor has it in its list of nodes, next to all others. The example is in `world.tscn` of a new project.

- **`new` says what the node is.** Here, it is a CharacterBody3D, which can walk and bumps into things. Godot calls `new` when it makes the node. This is not in the world yet then, and has nothing below it. For what needs that, there is `ready`.
- **Godot calls functions by their names.** These are the ones in its [documentation](https://docs.godotengine.org/en/4.8/classes/class_node.html), without the `_` in front of them: `ready`, `process`, `physics_process`, `input`, `enter_tree`, `exit_tree` and many others. The types have to be right, and the
  parameters can have any names. An error shows how a function should be. It is also an error if a name is only nearly right, and nobody else calls the function.
- **Fields that are not `private` are in the editor.** There, each player can have another `speed`. `new` says what it usually is. This works for numbers, Bool, String, vectors, [colours and the like](#colours-areas-and-places), enums without values, and [what Godot has names for](#names-for-numbers). Fields with other types are only for the program. Scripts in Godot's own language can
  read and change a field too, as in `$Player.speed = 8`. A number that does not fit is an error, and then nothing changes.
- **Each script needs a name of its own,** even if it is in another file or package, as Godot has all of them in one place. Godot has names too, such as `Tree`, which is a list in a window. In the same way, no field can be called `position` if the node has a place.

### Calling Godot

All functions of Godot have the names and parameters from its documentation:

```
fn ready(self) {
    let lamp = godot.OmniLight3D.new()
    lamp.set_position(Vector3.new(0.0, 3.0, 0.0))
    self.node.add_child(lamp)

    if let Some(camera) = godot.Camera3D.from(self.node.get_node("Camera")) {
        camera.look_at(lamp.get_global_position())
    }
}
```

| | |
|---|---|
| `godot.Node3D` | a class of Godot, which is a type here |
| `node.rotate_y(0.1)` | calls a function |
| `node.get_position()` and `node.set_position(place)` | what is `node.position` in Godot's own language. Mostly, the names start with `get_` or `is_`, and `set_` |
| `godot.OmniLight3D.new()` | makes an object |
| `godot.Camera3D.from(node)` | gives the object as a Camera3D. This is an Option, as it may be something else |
| `godot.Input.is_action_pressed("jump")` | classes with only one object have their functions on the name |

- **An object can be used as everything that it is.** A CharacterBody3D is also a Node3D, so it goes wherever one of these is wanted.
- **What can be missing is an Option,** for example what `get_node` gives. This works for an object that goes to Godot, too: `None` is none, and an object needs no `Some`.
- **What usually has the same value can be left out,** such as the last two parameters of `look_at`.
- **A node is there until somebody removes it,** mostly with `queue_free()`. No variable keeps it. A call to one that is gone stops with R0041. Most of what is no node, such as a picture or a sound, is there as long as somebody has it.
- **`a == b` is true if both are the same object.**
- **Vectors and colours have 32 bits for each number in Godot,** and 64 here. So some numbers are a little different when they come back: 0.1 becomes 0.10000000149011612.
- **Nearly all functions can be called:** 15,224 of the 15,227 that Godot has for games. The other three need an address in C and are the error E0369. They are for those who extend Godot itself. Only the class `Script` cannot be named, as `godot.Script` is the trait here. An object of it is there as what it is, such as a `godot.GDScript`.

### Names for numbers

Godot has names for many numbers, such as the keys of a keyboard. A program uses these as they are in the documentation:

```
paint.set_shading_mode(godot.BaseMaterial3D.SHADING_MODE_UNSHADED)
if godot.Input.is_key_pressed(godot.KEY_SPACE) { self.jump() }

match godot.ResourceSaver.save(world, "user://world.tscn") {
    godot.OK => print("saved")
    godot.ERR_FILE_CANT_WRITE => print("the disk is full")
    _ => print("something else")
}
```

- **Those that belong together have a type,** such as `godot.Key` or `godot.BaseMaterial3D.ShadingMode`. So a mouse button in the place of a key is an error. A program has to write the type only for a field or a parameter.
- **Names that belong to a vector in Godot are in `godot` itself:** `Vector3.AXIS_Y` is `godot.AXIS_Y` here, with the type `godot.Vector3.Axis`.
- **A `match` needs a `_`,** as a newer Godot can give a number that has no name here.
- **`to_int(key)` gives the number,** and `godot.Key.from(32)` makes one out of a number. A few names are only for an Int, such as `godot.Node.NOTIFICATION_READY`.
- **Some can be together,** such as the keys that are held with another one. These have `|`, `&` and `has`:

  ```
  const BOTH = godot.KEY_MASK_CTRL | godot.KEY_MASK_SHIFT

  if event.get_modifiers_mask().has(BOTH) { ... }
  ```
- **They can be in the editor.** A field that has such a type, and is not `private`, shows the names there.
- They have `==`, and can be a constant, the key of a Map, or in a [`Plain` struct](#plain-structs).

**A `godot.RID`** stands for something inside of Godot, such as a picture on the graphics card. A program gets it from one function, as in `mesh.get_rid()`, and gives it to others, mostly of `godot.RenderingServer`. It has `==`, and `is_valid()` says whether it stands for something.

### Colours, areas and places

Some numbers belong together, and have a struct in `godot`, with the fields from its documentation:

```
let lamp = godot.OmniLight3D.new()
lamp.set_color(godot.Color.new(1.0, 0.8, 0.5))

let place = self.node.get_global_transform()
let ahead = place.at(Vector3.new(0.0, 0.0, -2.0))   // two steps in front of it
```

| | Fields |
|---|---|
| `godot.Color` | `r`, `g`, `b` and `a`, mostly from 0.0 to 1.0. With an `a` of 0.0, nothing of it can be seen |
| `godot.Vector2i` `godot.Vector3i` `godot.Vector4i` | as in a vector, but whole, for example for the tiles of a map |
| `godot.Rect2` `godot.Rect2i` | `position` and `size`, in two dimensions |
| `godot.AABB` | the same in three |
| `godot.Plane` | `normal` and `d` |
| `godot.Quaternion` | `x`, `y`, `z` and `w`: how something is turned |
| `godot.Basis` | `x`, `y` and `z`, three times a Vector3: where a step to the right, up and back leads to |
| `godot.Transform3D` | `basis` and `origin`: how something is turned, and where it is |
| `godot.Transform2D` | `x`, `y` and `origin`, which is the same in two dimensions |
| `godot.Projection` | `x`, `y`, `z` and `w`, four times a Vector4: how a camera sees the world |

Each has a `new` that takes all fields in this order. Only that of a Color leaves out `a`, which is 1.0. For the rest, there is mostly a function of Godot. These are in cns-lang, as programs need them most:

| | Gives |
|---|---|
| `place.at(point)` | where a point leads to, for a Basis and both Transforms. In Godot's own language, this is `place * point` |
| `inner.then(outer)` | both, one after the other. In Godot, this is `outer * inner` |
| `place.inverse()` | the way back. In Godot, this is `affine_inverse()`. If all is pressed flat, there is none, and its numbers are infinite or NaN |
| `identity()` | for these three and a Quaternion, what changes nothing: `godot.Basis.identity()` |
| `colour.lerp(to, weight)` | what is between two colours, as for [vectors](#vectors) |

- They are [`Plain`](#plain-structs), have `==`, a text form and a form in JSON, and can be in the editor. Those with whole numbers can also be the key of a Map.
- **A whole number that does not fit into 32 bits stops the call** with R0001.

### Lists from Godot

What is an array in Godot is a List here:

```
for child in self.node.get_children() { print(child.get_name()) }

let line = godot.Line2D.new()
line.set_points([Vector2.new(0.0, 0.0), Vector2.new(100.0, 50.0)])
```

| In Godot | Here |
|---|---|
| `Array[Node]` and others with a type | `List<godot.Node>` |
| `PackedStringArray` | `List<String>` |
| `PackedInt32Array` `PackedInt64Array` | `List<Int>` |
| `PackedFloat32Array` `PackedFloat64Array` | `List<Float>` |
| `PackedVector2Array` and the like | `List<Vector2>` |
| `PackedColorArray` | `List<godot.Color>` |
| `PackedByteArray` | `Bytes` |
| `Array` without a type | `List<godot.Variant>`, see [below](#what-can-be-anything) |

- **Each call copies all of it.** So a change of a list changes nothing in Godot, until the program gives it back. A program that makes a landscape out of 100,000 points should do that once, and not for each picture.
- **A `PackedInt32Array` has 32 bits for each number.** One that does not fit stops the call with R0001.
- If there is no object in one place of a list from Godot, the first call to it stops with R0041, as for one that is gone.

### What can be anything

Some functions take or give a value of any type. In Godot, this is a *Variant*, and here it is the enum `godot.Variant`:

```
self.node.set_meta("price", godot.Variant.Int(20))

match self.node.get_meta("price") {
    Int(price) => print(price)
    String(text) => print(text)
    _ => print("it has none")
}
```

It has a variant for each type of Godot, with the name that Godot has for it: `Nil` for nothing, `Bool`, `Int`, `Float`, `String`, `Vector3`, `Color`, `Object` and so on.

- **Godot has three kinds of texts.** `String`, `StringName` and `NodePath` are all a String here. `value.text()` gives each of them, as an Option.
- **A `godot.Dictionary` has values by their keys,** and these can be anything too. Most of them are texts. For these, there is `goods.get("price")`, which gives an Option, and `goods.set("price", value)`. `godot.Dictionary.new()` makes an empty one.
- **A `godot.Object` can be each object of Godot.** `godot.Node3D.from(object)` gives it as what it is.
- **Functions that take any number of values** get them as a list:

  ```
  let _ = door.call("open", [godot.Variant.Float(0.5)])
  ```

  Nobody can look in advance whether there is such a function. If there is none, or if it takes other values, the call stops with R0043.
- As for all lists, the program has a copy. In Godot, an array can be in itself. A call that gives such a one stops with R0003.

### Signals

Something has happened, such as a click on a button, and Godot tells everybody who wants to know:

```
struct Menu: godot.Script {
    node: godot.Control

    fn new(node: godot.Control) -> Menu { return Menu { node: node } }

    fn ready(self) {
        if let Some(button) = self.node.get_node("Start") {
            button.connect("pressed", godot.Callable.new(self, "start"))
        }
    }

    fn start(mut self) { print("here it goes") }
}
```

`godot.Callable.new` takes a script, or an object of Godot, and the name of one of its functions. What comes out can go to everything in Godot that calls a function later.

- **The compiler looks whether there is this function.** The name has to be a text in the source for that. The script needs a field with its node, as the object that Godot knows.
- **The parameters have to fit to what the signal gives,** which is in Godot's documentation. Here, each of them can be a number, Bool, String, Bytes, an object or an Option of one, a struct or another type of `godot`, or a List of these without objects. If a value does not fit when the signal comes, Godot shows an error, and does not call the function.
- **Everybody can call such functions.** In Godot's own language, `$Menu.start()` works for each function of a script that has `self`, and parameters and a result as above. This is the same as for its fields, which are in the editor. Left out are those that the class of the node has as well, and those that Godot calls itself, such as `ready`.
- **If the script is in the middle of a change, the call waits** until that is over, see [below](#what-a-script-cannot-do).
- A `godot.Signal` only comes from Godot, and a program can give it back. Scripts have no signals of their own yet, but `self.node.add_user_signal("opened")` adds one, and `self.node.emit_signal("opened")` tells everybody.

### Errors in a game

An error ends the call, and not the game. Godot shows it, also in the editor under "Debugger":

```
SCRIPT ERROR: [R0008] Stopped: no element 3, as they go from 0 to 2
  in Player.next (src/player.cns:24:16)
  in Player.process (src/player.cns:18:9)
          at: Player.next (src/player.cns:24)
```

This node gets no more calls then, and everything else goes on. If Godot wanted a value, it gets an empty one. It is the same for an error in `new`, for too many nested calls, and if the scripts need more memory than they may: 1 GiB together, or what `--memory` says. Only an error in
[a function that C calls](#functions-that-c-calls) ends the whole game.

### What a script cannot do

- **Wait.** The picture stands still until each script has ended. So `sleep`, HTTP, databases, `Input.line` and [tasks](#tasks) are the error E0603, with the way there. For what should happen later, add up the seconds that `process` gets.
- **Run in several threads.** All scripts are in the one in which Godot starts. If somebody lets Godot use others for a node, its script is not called, and the error is R0042.
- **Change its fields in the middle of a change.** If a function with `mut self` takes its own node out of the world, Godot calls `exit_tree` of the same script at once. That call waits until the first one has ended. If Godot needs a value at once, it gets an empty one, and the error is R0042.
  Functions with `self` only read, so they can be inside of each other.
- **Run in the VM.** There is no Godot in `cns test`, so a call to it stops a test with R0027. Put the rules of a game into files without `import godot`. Then tests can try them.

### The library

Godot loads the scripts as a library:

```
$ cns build --native
wrote cns/libisland.linux-x86_64.so
wrote cns/island.gdextension
```

It finds both files by itself. `cns run --native` does the same, and then starts the game. What comes after `--` is for Godot, as in `cns run --native -- --fullscreen`.

- **The editor can stay open.** When its window comes to the front again, it loads the new library. New fields are there then, and what somebody has set in the world stays.
- **`--for` makes one for [another system](#for-other-systems),** such as `--for android-arm64`. Each has its own file, so all of them can be there. Godot's editor then makes the finished game for that system, which nobody has tried yet with scripts by `cns`. There is none for browsers.
- **Godot has to prepare pictures and models** before a game can load them. Its editor does that, and so does `cns run --native` the first time. For new ones, open the editor or start `godot --headless --import`.
- **Neither `cns/` nor `.godot/` belongs into Git.** A new project has a `.gitignore` for that.

[Packages](#packages) can call Godot and have scripts too. They need `allow = ["raw"]`, as Godot can do anything. With `[godot]` in its own `common.toml`, a package can be checked and tested alone.

## Calls to C

Libraries for windows, sound or devices are mostly written in C. A program can call them, once it says what is there:

```
extern "SDL3" {
    type Window
    fn SDL_Init(parts: UInt32) -> Bool
    fn SDL_CreateWindow(title: String, width: Int32, height: Int32, flags: UInt64) -> Option<Pointer<Window>>
    fn SDL_GetWindowSize(window: Pointer<Window>, width: mut Int32, height: mut Int32) -> Bool
}

fn width(window: Pointer<Window>) -> Int32 {
    var width: Int32 = 0
    var height: Int32 = 0
    let _ = unsafe { SDL_GetWindowSize(window, mut width, mut height) }
    return width
}
```

`extern` names a library, here `libSDL3.so`, or a C file of the project. `extern "sound.c"` starts looking where the file of the source is. `cns` needs no headers and no package for
developers, only the library itself. `"c"` and `"m"` are always there: they have what belongs to C, such as `getpid` and `cbrt`. With `pub`, other files can use a function or a type
too.

**C believes what stands here.** If a type is wrong, C reads or changes memory that it should not, and nobody notices at once. So each call is in `unsafe { ... }`. It says: somebody has compared this with the
description of the library. That is all it does. In it, everything is checked as everywhere else. `unsafe { ... }` can stand around several lines, or be a value, as above. If nothing in it needs it, that is an error.

**Only native programs can call C.** Everywhere else, also in [tests](#tests), such a call stops the program with R0027. So it is best to keep these calls in a file of their own,
and all that can be tested in others. `examples/blocks` is a game that does so. Such a program starts with [`cns run --native`](#native-programs).

It is an [effect](#effects), `raw`, as nobody can tell what C does. A package needs `allow = ["raw"]` for it.

### What C gets

| Here | In C |
|---|---|
| whole numbers, `Float32`, `Float` | the number with as many bits: `int32_t` for an Int32, `int64_t` for an Int, `double` for a Float |
| `Bool` | `bool` |
| `String` | `const char *`: a copy with a zero at its end. If there is a zero in the String, the program stops with R0029 |
| `Bytes` | `const uint8_t *`. C needs their length as well: `write(data, data.len())` |
| a struct with a [`Layout`](#layout), an [Array](#arrays) of numbers or of these | a pointer to it |
| [`Pointer<T>`](#pointers) | `T *` |
| `fn(Int32) -> Bool` | a pointer to a [function](#functions-that-c-calls) |
| `Option` of a String, Bytes, struct, Array, Pointer or function | the same, and `NULL` for `None` |

With `mut`, C can change a number, a Bool, a Pointer, an `Option<Pointer<T>>`, a struct with a `Layout` or an Array, as it gets a pointer to it. What others have of the same value stays as it is.
For a text that C writes, use an `Array<UInt8, 256>`.

A function in C can give a number, a Bool, a Pointer, a String, an Option of the last two, or nothing. A String is copied, and C keeps its own. If C has to be told that a text is no longer
needed, let it give a Pointer.

- **All of it is only there during the call.** If C keeps a pointer to a String or a struct for later, it points to something else then. Such a library needs a few lines of C that make a copy.
- A struct cannot be passed as a value, only as a pointer. C functions with any number of values, such as `printf`, cannot be called. For both, a few lines of C help: `extern "print.c"`.
- A name that is only a macro in a header is not in the library. Write what it stands for, as a [constant](#constants) for example.
- The names of functions are those in C. If somebody else needs a better one, write a function around it.

### Pointers

`Pointer<T>` is the place of something that C has. Mostly, it is only for passing it back. If it is known what is there, [raw memory](#raw-memory) has ways to look at it and to change it.

- `T` is a number, a Bool, a struct with a `Layout`, an Array of these, another Pointer, a type parameter with `Layout`, or a type that only C knows, as `type Window` says.
- **It always points to something.** If C gives `NULL`, the program stops with R0028. Where that can happen, declare `Option<Pointer<T>>`.
- It is copied, and has `==`. It has no text form, and is not in JSON. In a `Layout`, use a UInt64 for its address.
- Nobody knows when C frees what is there. Using it after that is a mistake that harms the memory. So give it to a struct that has the functions for it, with the Pointer as a `private` field.

### Functions that C calls

Some libraries want a function that they call for each result, or to compare two values:

```
extern "c" {
    fn qsort(all: mut Array<Int32, 5>, count: UInt64, size: UInt64, compare: fn(Int32, Int32) -> Int32)
}
```

This is wrong, and shows why `unsafe` is there: C calls `compare` with two pointers, and not with numbers. For that, there are structs with a `Layout` and one field:

```
struct Number: Layout { n: Int32 }

extern "c" {
    fn qsort(all: mut Array<Number, 5>, count: UInt64, size: UInt64, compare: fn(Number, Number) -> Int32)
}

fn compare(a: Number, b: Number) -> Int32 { return a.n - b.n }

unsafe { qsort(mut numbers, 5, 4, compare) }
```

- Such a function gets numbers, Bools, Strings, Pointers, an Option of the last two, structs with a `Layout` and Arrays. With `mut`, it can change what C has. It gives a number, a Bool,
  a Pointer or nothing.
- C often passes on a `void *` for whoever calls. There are no functions that remember variables, so this is a Pointer that comes from C, or `None`.
- It cannot wait: no `sleep`, no channel, no HTTP, no database, and no `scope` with tasks in it. C would wait in the middle of its work, so this stops the program with R0030.
- An error in it stops the whole program, also in a [request](#errors-and-limits) that would only end itself otherwise. C cannot be left in the middle.
- A call from another thread stops the program with R0031.

### If something is missing

```
[E0702] Error: `SDL_CreateWindo` is not in SDL3
```

`cns check` looks at the types, and `cns build --native` and `cns run --native` whether everything is there: the library, the C file and each function that the program calls. A C file is compiled with `-O2`,
and its own errors are shown as the C compiler reports them. With `cns build --c`, the last lines name what else the program needs.

C has at least 2 MB for its own calls, also in a [task](#tasks). It holds up all other tasks until it is done.

### Libraries in JavaScript

In a [browser](#in-a-browser), there is no `libSDL3.so`. There, `extern "SDL3"` stands for a file `SDL3.js`, with functions that have the same names. So the source of a program stays the same.

This one comes with `cns`. For all others, `--libraries` names a folder:

```
$ cns build --native --for web --libraries web talk.cns
```

The file is a part of the page then. It has one function, which is called like the library. That gets `page`, and gives all functions that the program can call:

```js
// web/speaker.js
function speaker(page) {
    return {
        say: function (text, loudness) {
            var words = new SpeechSynthesisUtterance(page.text(text));
            words.volume = loudness;
            speechSynthesis.speak(words);
            return true;
        }
    };
}
```

```
extern "speaker" {
    fn say(text: String, loudness: Float) -> Bool
}

fn main() {
    let _ = unsafe { say("Hello", 0.5) }
}
```

| Here | In JavaScript |
|---|---|
| all numbers | a number. It has the 53 bits of a Float. If an Int or UInt64 does not fit, the program stops with R0040 |
| `Bool` | 1 or 0 for a parameter. As a result, give `true` or `false` |
| all else | an address, or 0 for `None` |

An address is where something is in the memory of the program. It has 32 bits. A struct or an Array is there as its [`Layout`](#layout) says, and with `mut`, the function can change it. This is what `page` has for it:

| | |
|---|---|
| `page.memory()` | all memory of the program, as an `ArrayBuffer`. `new DataView(page.memory()).getFloat32(address, true)` reads a Float32. Ask for it again in each call, as the browser can move it |
| `page.text(address)` | the text of a String, or `""` for 0 |
| `page.keep(text)` | puts a text there, and gives its address, for a function that gives a String. It stays there until `page.free(address)` |
| `page.malloc(size)`, `page.free(address)` | as in C |
| `page.show(element)` | puts an element of the page over all that the program has printed, as its window. `null` takes it away. This also happens at the end |

- **A function has to return at once.** The program can wait, with `sleep`, and ask again later.
- **It cannot call the program.** A function as a parameter is E0702. If something happens, keep it until the program asks, as `SDL_PollEvent` does.
- An error that it throws stops the program with R0040, and the console of the browser shows where in the file that was.
- `cns` only looks whether the names of all functions are in the file. The rest is seen when the page starts.
- If it is for TVs too, only use what browsers knew in 2018. So there is no `?.` and no `??` in it.
- Each call needs `unsafe`, as in C: with an address, it can write anywhere.
- If a folder has a file for `"SDL3"`, `cns` takes that instead of its own. That one is in the folder `systems` of the archive for [other systems](#for-other-systems), so one can copy it and add to it. In the source of `cns`, it is `crates/cns-cli/src/SDL3.js`.

## Raw memory

A driver writes to a place that the processor's manual names. An allocator hands out parts of a large area. For such programs there is `std/raw`. Nobody else needs it: lists, arrays and structs take
only a little longer, and cannot go wrong like this.

```
import std/raw

struct Point: Layout { x: Int32, y: Int32 }

fn main() {
    let points: Pointer<Point> = unsafe { raw.allocate(100) }
    unsafe {
        raw.fill(points, Point { x: 0, y: 0 }, 100)
        points.write(3, Point { x: 5, y: 7 })
        print(points.read(3).y)    // 7
        raw.free(points)
    }
}
```

A `Pointer<T>` is an address, and what is there: `T` has a [`Layout`](#layout), or is a number, or an Array of these. It is the same type as for [calls to C](#pointers), so a program can look at what C gives it.

| | | `unsafe` |
|---|---|---|
| `raw.at(address)` | the Pointer with this address, which is a UInt64: `let screen: Pointer<UInt16> = raw.at(0xb8000)` | |
| `pointer.address()` | the other way | |
| `pointer.plus(n)` | the Pointer to the element that is `n` further. `n` can be less than 0 | |
| `==` | whether both have the same address | |
| `pointer.read(n)` | the `n`th element from there, counted from 0 | yes |
| `pointer.write(n, value)` | writes it | yes |
| `pointer.read_bytes(n)` | the first `n` bytes, as [Bytes](#bytes) | yes |
| `pointer.write_bytes(bytes)` | writes all of these | yes |
| `raw.allocate(n)` | memory for `n` elements. Nothing is in it yet | yes |
| `raw.free(pointer)` | gives back what `allocate` gave | yes |
| `raw.copy(from, to, n)` | copies `n` elements. Both places can overlap | yes |
| `raw.fill(to, value, n)` | writes the same value `n` times | yes |

- **What needs `unsafe` can harm the memory.** Nobody knows natively whether something is there, or whether it is freed later. As for C, `unsafe` marks where somebody has thought about it, and it is the
  [effect](#effects) `raw`.
- **Each `read` and `write` happens,** once and in the order in which it is written, also if nobody needs the result. Each number is read or written in one piece, and those of a struct or an Array one after the other.
  So devices work without a word of their own for them. `copy`, `fill`, `read_bytes` and `write_bytes` are for large areas, and as fast as in C, which can do them in any order.
- A loop with `read` and `write` takes up to 1.4 times as long as in C, because each step checks that the address is one that exists.
- To see the same place as something else, take its address: `let bytes: Pointer<UInt8> = raw.at(points.address())`. The lowest byte of a number comes first.
- A Pointer never has the address 0, and `plus` cannot get there: that stops the program with R0032. Where there can be nothing, use an `Option<Pointer<T>>`. In a struct with a `Layout`, use a UInt64
  for the address, and compare it with 0 before `raw.at`.
- Raw memory counts for the [limit on memory](#stopping). Nobody frees what a program forgets, also not at the end of a [request](#errors-and-limits).

**In the VM, each of these is checked.** That holds for `cns run` and `cns test`, with any seed. The program stops where it reads or writes behind the end, uses what was freed or was never there, reads what nobody has written, frees
something twice, or has a number at an address that is no multiple of its size. The addresses there are not real, so a program that uses `raw.at(0xb8000)` stops too.

```
[R0033] Stopped: this needs the bytes 16 to 23, but there are only 0 to 15
  in main (main.cns:5:14)
```

So an allocator or a List of one's own can be tried without a risk, before it runs natively. This is one, for any type that has a form in memory:

```
struct Buffer<T: Layout> {
    private start: Pointer<T>
    private room: Int
    private size: Int

    fn add(mut self, value: T) {
        if self.size == self.room {
            let larger: Pointer<T> = unsafe { raw.allocate(2 * self.room) }
            unsafe {
                raw.copy(self.start, larger, self.size)
                raw.free(self.start)
            }
            self.start = larger
            self.room *= 2
        }
        unsafe { self.start.write(self.size, value) }
        self.size += 1
    }
}
```

## Programs without a system

A program can also be the first one that a computer starts: a small kernel, or what runs on a device. `common.toml` says so:

```
[package]
name = "tiny"
system = "none"
memory = "16 MiB"
```

`cns build --native` makes a file from this that QEMU can start, or a real computer with GRUB. `cns run --native` starts it in QEMU at once, and what it prints is in the terminal:

```
$ cns run --native
hello
```

- **It is the same language,** with Lists, Strings, JSON, decimals, tasks, channels, `sleep` and `Time.now()`. The part that starts the processor is in `cns`, so the program needs no
  assembly and no linker script. It takes up 0.5 MB.
- **There are no files, network, databases, environment or input,** and no libraries. A [C file](#calls-to-c) next to the source can be a part of it. What does not work is an error of the compiler, which shows the way there.
  Only what `main` reaches counts, so tests can still use files:

```
[E0603] Error: a program without a system cannot use files
   ╭─[ src/main.cns:4:5 ]
   │
 4 │     report.save("x")
   │     ────────┬───────
   │             ╰───────── this leads to `File.write`
   │
   ├─[ src/report.cns:2:11 ]
   │
 2 │     match File.write("orders.txt", text) {
   │           ───────────────┬──────────────
   │                          ╰──────────────── here
   │
   │ Help: the way there is `main > report.save > File.write`, and common.toml says `system = "none"`
```

- `memory` is all that it can use, from `1 MiB` to `2 GiB`, with `KiB`, `MiB` or `GiB`. Without this line, there are 16 MiB. Lists, Strings and the stacks of tasks come from it. If it is used up, the program stops with R0010 and the active calls.
  In the VM, `memory` is the limit too.
- `print` writes to the serial port, and so does the report when it stops. That is the first one of a PC, with 115,200 bits a second. A program can also [show both itself](#text-on-the-screen).
- When `main` is over, or the program was stopped, the processor halts. In QEMU, `cns run --native` ends then, with the exit code of the program. QEMU cannot tell more than 126 of them apart, so larger ones become 126.
- If the processor finds an error, there is no system that would end the program. So this is a report like any other, with the calls:

```
[R0037] Stopped: there is no memory at the address 0x5000000000
  in at (src/main.cns:10:21)
  in main (src/main.cns:17:11)
```

- The first 4 GB of addresses are those of the computer, so a [Pointer](#raw-memory) to `0xb8000` is the screen of a PC. Only the first 4 KB are missing, to find mistakes.
- This is for processors by Intel and AMD with 64 bits, and can be built on such a computer with Linux. QEMU is a package of its own, such as `qemu-system-x86`.

`cns run` and `cns test` run it in the VM, as every other program. `examples/tiny` is a small kernel: it has a driver for the keyboard, a screen, and two programs that never end and take turns.

### Interrupts and ports

A device says with an interrupt that it has something new. For the program, this is one more thing that a task can wait for:

```
import std/bare

fn driver(keys: Channel<UInt8>) {
    while true {
        while (unsafe { bare.read_port(0x64) } & 1) == 1 {
            keys.send(unsafe { bare.read_port(0x60) })
        }
        bare.wait_for(bare.Line.Keyboard)
    }
}
```

| | |
|---|---|
| `bare.wait_for(line)` | waits for an interrupt from there. If one came since the last call, it returns at once |
| `bare.Line` | `Keyboard`, `Mouse`, `Serial1`, `Serial2`, and `Other(n)` with a number from 1 to 15. There is no 2, and the timer has 0 |
| `bare.read_port(port)` | reads a `UInt8` from a port of the processor. `read_port16` and `read_port32` read a `UInt16` and a `UInt32` |
| `bare.write_port(port, value)` | writes one, as do `write_port16` and `write_port32` |
| `bare.halt()` | ends the program with all of its tasks, and stops the processor. The exit code is 0 |

- **No code of the program runs in the middle of something else.** The task that is running lets the others go on at its next call or loop iteration, and the one that waited is the first of them. In QEMU, it took 0.02 ms from
  the interrupt to that task in half of the cases, and at most 0.08 ms, while three others never waited.
- **No interrupt is lost.** A line is quiet after an interrupt, until somebody waits for it again. What came in between comes then. Several can count as one, and there can be one for something that was already read. So a driver
  asks the device what there is, as above. It does so before it waits for the first time: what was there before the program can keep a device from sending more.
- Nobody else has a turn between two uses of ports, unless there is a call, a loop or something else to wait for.
- Ports need `unsafe`, as a device can do anything, also to the memory. A package needs [`allow = ["raw"]`](#packages) for them. Without `unsafe`, this is the error E0367.
- `cns` itself uses the first serial port, the timer and the part that hands on the interrupts, which are the ports `0x20`, `0x21`, `0x40` to `0x43`, `0x61`, `0xa0`, `0xa1` and `0x3f8` to `0x3ff`.
- If a program uses ports, interrupts or raw memory, `cns run --native` opens a window with the screen of the computer, as long as there is a desktop.

A native program for a system can do none of this, and gets the error E0604 with the way there.

### Trying a driver

In the VM, there is no keyboard, so a task of the program is the device. What it does is up to a type with the trait `bare.Device`:

```
struct Typed: bare.Device {
    codes: List<Int>
    is_new: Bool
    last: Int

    // Called again and again, at any moment. Gives the line for an interrupt, if there is one now.
    fn interrupt(mut self) -> Option<bare.Line> {
        if self.is_new || self.codes.len() == 0 { return None }
        self.last = self.codes.remove(0)
        self.is_new = true
        return Some(bare.Line.Keyboard)
    }

    fn read(mut self, port: UInt16) -> Int {
        if port == 0x64 { return if self.is_new { 1 } else { 0 } }
        self.is_new = false
        return self.last
    }

    fn write(mut self, port: UInt16, value: Int) {}
}

test "every key comes once" {
    let keys: Channel<UInt8> = Channel.new(4)
    scope {
        spawn bare.simulate(Typed { codes: [30, 158, 48], is_new: false, last: 0 })
        spawn driver(keys)
        for code in [30, 158, 48] {
            match keys.receive() {
                Some(key) => assert(to_int(key) == code)
                None => {}
            }
        }
        return
    }
}
```

- `cns test` runs this with 100 seeds, and each has other moments for the interrupts: right after another task, or up to 16 ms later. So it finds a driver that reads the first key without asking whether there is one.
- `read` gives an Int, of which the lowest 8, 16 or 32 bits count.
- There is one device at a time, for all ports and lines. A second one stops the program with R0039.
- If a task uses a port and there is no device, it waits for one. If then all tasks wait, the program stops with R0017. The same happens if a device had 1,000 moments in which nothing else went on, and sent nothing.
- This works in every program, also with a system, and only in the VM. In a native program, `bare.simulate` is the error E0604.

### Text on the screen

```
fn show(text: String) {
    // writes it to the screen
}

fn main() {
    bare.print_with(show)
    print("hello")
}
```

- From then on, `print` calls this function, in the whole program and its packages. As a function [remembers nothing](#functions-as-values), it can write to the last line of the screen, for example, and move the others up before that.
- If an error stops a native program, the report goes to the serial port, and then line by line to this function. It cannot wait for other tasks then.
- `bare.to_serial(text)` always writes to the serial port. A `print` in the function itself would call it again, without an end.

## Reserved words

`self` is only for [methods](#methods).
`test`, `with` and `faults` are only special in the first line of a [test](#tests), and `from` only in front of the
[type of an error](#errors-of-another-type).
`extern` is only special in front of the name of a [library](#calls-to-c), and `type` only inside of its braces.
`unsafe` is only for calls to C and [raw memory](#raw-memory). `actor` is set aside for later.
`impl`, `async` and `await` are rejected on purpose; see [decisions](decisions.md).
