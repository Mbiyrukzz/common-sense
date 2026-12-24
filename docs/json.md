# JSON from structs and back

*Status: approved, and all [steps](#steps) are implemented. The
[language reference](language.md#json-from-structs-and-back) says how to use it.*

A program can take a [Json](language.md#json) apart field by field, and build one the same way. For a type with ten
fields, that is twenty lines in which it is easy to mix up two names. This document says how the compiler writes them.
[Choices](#choices) gives the reasons.

## Example

```
struct Line: FromJson + ToJson {
    item: String
    count: Int
    price: Decimal
}

struct Order: FromJson + ToJson {
    id: Option<String>
    lines: List<Line>
    at: Date
}

fn read(body: String) -> Result<Order, String> {
    let order: Order = from_json(body.parse_json()?)?
    if order.lines.len() == 0 { return Err("an order needs at least one line") }
    return Ok(order)
}
```

```
read("{\"lines\": [{\"item\": \"tea\", \"count\": \"2\", \"price\": 19.90}], \"at\": \"2026-12-24\"}")

lines[0].count: expected a whole number, found a text
```

The other way is `to_json(order)`. The functions of [HTTP](http.md) do this by themselves, so `http.json(200, order)`
is enough.

## Two traits

`FromJson` and `ToJson` are built in. A type that names one of them gets its function from the compiler, unless it has one of
its own:

| Trait | Function in the type | Built-in function that uses it |
|---|---|---|
| `ToJson` | `fn to_json(self) -> Json` | `to_json(value)` |
| `FromJson` | `fn from_json(json: Json) -> Result<Order, String>` | `from_json(json)`, for the type that is wanted there |

- This is like `to_string`, except that the compiler writes nothing for a type that does not ask for it.
- `Order.from_json(json)` works as well. That is shorter where nothing else names the type, as in a `match`.
- Numbers, Bool, String, Date, Time and Json itself have both. A List, an Option, and a Map with Strings as keys have
  them if what is inside does.
- Both are constraints for generic code too: `struct Page<T: ToJson>: ToJson { items: List<T>, next: Option<String> }`.

### What becomes what

| Type | JSON | When reading |
|---|---|---|
| Int, Decimal | a number | an Int has to be whole and fit, so `3.0` is fine and `3.5` is not |
| Float | a number | the nearest Float |
| Bool, String | the same | |
| Date, Time | a text, `"2026-12-24"` or `"2026-12-24T09:30:00Z"` | the same forms as `parse_date` and `parse_time` |
| `Option<T>` | `null`, or the value | a missing field is `None` too |
| `List<T>`, `Map<String, T>` | an array, an object | |
| a struct | an object with its fields, in their order | other fields in the JSON are ignored |
| an enum without values | a text with the name of the variant | any other text is an error, which lists the names |

There is no usual form for a Duration, a Map with other keys, or an enum with values. If a type has one of these, the
compiler says so, and the type needs a function of its own.

What becomes `null` is always read as `None`. So an Option in another one, or with `Json.Null` in it, does not come back as it
was.

A Float can be something that a Json cannot hold: NaN, infinite, or with more than 34 digits before the point. Then
`to_json` stops the program with a new code, R0023. A Json has 34 digits behind the point, and those of a tiny Float that are
further behind are rounded.

### Other names

If a field or variant has another name in JSON, it stands behind `as`:

```
enum Status: FromJson + ToJson {
    Open as "open"
    Shipped as "in-transit"
}

struct Parcel: FromJson {
    status: Status
    created_at: Time as "createdAt"
}
```

Two fields or variants with the same name in JSON are an error. So is an `as` that has no effect, because the type has no
function that the compiler writes.

### Private fields

The compiler writes no functions for a struct with `private` fields. `to_json` would show them, and `from_json` would make
values that nobody has checked. Such a type can still have the traits, with functions of its own.

### When something is wrong

The message says where, and what was expected there. It never contains the value, as that can be a password:

```
lines[2].count: missing
at: expected a date such as 2026-12-24, found a number
expected an object, found a list
```

Only the first mistake is reported.

A name that is not like one in a program stands in brackets, as the key of a Map does: `["created-at"]: missing`.

A function of a type's own only says what is wrong, and the place is put in front. If its message starts with a place in that
type, as in `password: too short`, both become one: `users[1].password: too short`.

## `?` passes on what is wanted

In `let order: Order = from_json(json)?`, the type of the variable has to reach the call through the `?`. So if `T` is wanted,
`value?` wants a `Result<T, ...>` or an `Option<T>`. Programs that compiled before this mean the same as they did.
[Databases](databases.md) need this as well.

## With HTTP

`http.json`, `http.post` and `with_json` take any value with `ToJson`, instead of only a Json. As a Json has it too, all
calls that exist stay as they are.

## Choices

**A type says that it wants this.** Else, somebody would send a `User` with its password to everybody one day, just by
handing it to `http.json`. It is the same rule as for the [text form](language.md#text-forms).

**Two traits, not one.** The risks differ. Writing can show too much, and reading can set too much: if a `User` with a
field `is_admin` can be read from a request, anybody can become one. With two names, a type such as `NewUser` for the
request is the obvious way.

**Other fields are ignored.** A service that somebody else runs can send new fields at any time, and that must not stop
its clients. The price is that a wrong name for an optional field goes unnoticed. If the field has to be there, it is an error.

**`None` becomes `null`.** So whoever reads it sees that there is such a field. For a change where a missing field means
"leave it", and `null` means "remove it", a program reads the Json itself.

**An enum with values has no form.** There are several in use, such as `{"Paid": 9.5}` and
`{"type": "Paid", "amount": 9.5}`. A form that nobody chose would be hard to change later, since others would already
depend on it.

**`as`, not a comment or a second language.** Imports have it already with the same meaning. What it says is checked by
the compiler.

**A default from a trait does not count.** A trait can have a `to_json` with a body, for example one that shows nothing. If a
type has that trait and `ToJson`, it has to write its own function. Else, the one of the compiler would win without a word, and
show everything.

**One mistake at a time.** A list of all of them is nice for a form that people fill in. But then a program needs one text for
each field in the words of its users, and should check the values anyway.

## In the compiler

- The compiler writes the functions as code of the language, so the VM stays as it is. It only got one more function, which
  turns a Float into a number for JSON.
- Everything else, such as what to do with a List, is in `std/json.cns`. This is a file like `std/http.cns`, but no program can
  import it, and it is only there if a program needs it.
- What a type's own function does, such as writing a file, counts as an [effect](effects.md) of whoever turns it into JSON.
- For an order with three lines, parsing its 150 characters takes about 4 µs, and making the structs another 5 µs. Making
  the JSON and its text takes 6 µs. With functions written by hand, making the structs takes 4 µs.
- Later, a function in the VM could go from the text straight to the struct, without a Json in between. Nothing in a program
  would have to change for that.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. `?` passes on the type. `ToJson` and `FromJson` for structs with everything that can be in them, and the two functions.
   *Test:* for random types and values, reading what was written gives the same value again, and the JSON is what
   Python reads as well. If one place in it is broken at random, the message names exactly this place. *Done.*
2. Enums, `as`, and the functions of `http`. The examples use them. *Test:* as above, and all programs that call the
   functions of `http` with a Json give the same as before. *Done.*

Left for later: enums with values, all mistakes at once, a Duration, and a description of the types for others, such as
OpenAPI.
