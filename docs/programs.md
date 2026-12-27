# What larger programs need

*Status: approved, and all five steps are done. The [language reference](language.md) says how they work.*

To find out what is missing in the language, I wrote three programs of 500 to 700 lines, using only what the [language reference](language.md) says:

| Program | Is | Lines |
|---|---|---|
| `examples/site` | a tool that makes a website out of Markdown files | 644 |
| `examples/caves` | a game with random caves, and monsters that find their way | 713 |
| `examples/rooms` | a service that books rooms, with people, HTTP and a database | 504 |

This document says what got in the way, and what should be there before others try the language.

## What went well

- At the first tries, `cns check` found 1 error in the site, 9 in the caves and 8 in the service. Each message said what was wrong, except the 4 of the bug below.
- If the service looks for a free room before its transaction starts, its test finds the mistake with the first seed.
- All 9 queries that are written where they are used were checked.

**One bug was found, and is fixed:** a struct with `sql.Row` could not be `pub`. So no program with its queries in a file of their own could compile.

## What cannot be done at all

| Missing | In |
|---|---|
| Arguments from the command line. The site always reads `pages` and writes to `out` | site |
| An exit code. If a page has a mistake, the site prints it like any other text, and a script believes that all went well | site |
| Reading what somebody types. So the hero in the caves plays alone | caves |
| Making a folder. `out` has to be there already | site |

## What takes too many lines

How often it was needed, without counting tests:

| Missing | Times | Instead |
|---|---|---|
| `?` for another type of error | 6 | a `match` with `Err(error) => return Err(Problem.Database(error))` |
| Something only for `Some` | 9 | a `match` with `None => {}` |
| Small structs that are copied like numbers, with `==` | 11 | `copy(place)`, and a method `is` to compare |
| `match` for a String, an Int or a Bool, and `if` that gives a value | 4 | a chain of `else if`, or a `var` that is changed at once |
| More for Lists: `contains`, `slice`, adding another List, an order of one's own | 4 | a Map where a List would do, loops, and 15 lines for sorting pages by day |

In 4 more places, the site puts the name of the file next to the error. No short form would help there.

## Proposal

In this order. Each step is finished with its tests and a part in the language reference before the next one starts.

### 1. Tools

*Done.* `examples/site` gets its folders as arguments, makes the second one and has exit codes. In `examples/caves`, somebody can play with
`cns run -- play`.

```
fn main() -> Result<Int, FileError> {
    let args = Env.args()
    if args.len() != 2 {
        print("use it like this: site pages out")
        return Ok(2)
    }
    File.make_folder(args[1])?
    ...
    return Ok(0)
}
```

- `Env.args()` is a List of Strings: what comes after the name of the program, as in `./site pages out`. With `cns run`, it is what comes after `--`. It belongs to the effect `env`.
- `main` can return a `Result<Int, E>`, if `E` has a text form. `Ok(0)` is the exit code. For an `Err`, the program shows `error: ` and the text where errors go, and the exit code is 1.
  Without a result, `main` is as before.
- `Input.line()` waits for a line and gives an `Option<String>`, with `None` at the end. Meanwhile, other tasks go on. In a test there is nothing to read, so it is always `None`.
- `File.make_folder(path)` makes a folder, and those around it. It is fine if it is there already. The result says whether it is new.

Single keys, as a real game needs them, come with calls to C in 0.5.

### 2. Errors of another type

*Done.* `examples/rooms` uses it for its database, and for requests that cannot be read. In `examples/site`, each error also has the name of a file, so it stays as it was.

```
enum Problem {
    NotAllowed
    Database(from sql.Error)
}

fn person(db: sql.Database, token: String) -> Result<store.Person, Problem> {
    let found = store.person(db, token)?      // an sql.Error becomes a Problem.Database
    ...
}
```

`from` says that `?` may make this variant out of such an error. Without it, nothing changes. It cannot be there twice for the same type, or for two that could be the same in a generic enum.

### 3. Choosing

*Done.* It made the examples shorter in about 20 places. The tests with random programs and random queries use all of it as well.

```
if let Some(why) = mistake(wish) { return Err(Problem.Wrong(why)) }

let name = if i == 0 { "th" } else { "td" }

match key {
    "title" => title = value
    "tags" => tags = value.split(",")
    _ => return wrong(at, "nobody knows `${key}`")
}
```

- `if let` takes one pattern, and can have an `else`.
- An `if` with an `else` gives a value where one is needed. Then each side is only that value, or leaves, as in a `match`.
- `match` also takes an Int, a String or a Bool. For Int and String, there has to be a `_`.

### 4. Lists

*Done.* `examples/site` sorts its pages with it, and is 23 lines shorter.

| Method | Does |
|---|---|
| `contains(value)` | whether it is in there, for all types with `==` |
| `slice(start, end)` | a new List with a copy of these |
| `add(other)` | puts all elements of another List at the end, and takes it |

`sort` also works for a struct with an order of its own:

```
struct Page: Sortable {
    title: String
    date: Date

    fn is_before(self, other: Page) -> Bool { return self.date > other.date }
}
```

### 5. Small structs

```
struct Place: Plain { x: Int, y: Int }
```

A struct with `Plain` is copied when it is used, like an Int. It has `==`, and can be the key of a Map. All its fields have to be like that too, so a List cannot be one of them.
The game of 0.5 will need this for every position and colour.

*Done.* In `examples/caves`, places and the hero are `Plain`. That made 14 calls of `copy` and the method that compared two places unnecessary.

## Written down for later

- **Functions as values.** They are planned for [0.5](roadmap.md#05-the-low-level-part). *[Constants](language.md#constants) are done:* `pub const LAST_LEVEL = 4`
  in `examples/caves` was a function before.
- **Patterns in patterns, and one arm for two variants.** Without them, there were 4 times a `match` in a `match`, and 10 arms that say the same as the one before.
- **Texts over several lines.** The frame of a page is one line with 250 characters.
- **A variable hides a module with the same name.** `game: game.Game` is natural, but then `game.Move` is an error. It says so, and the way out is another name.
- **Queries that two functions make together.** The two in `examples/rooms` are listed as not checked. The compiler could follow a function that only puts an `Sql` together.
- **Tests that calculate a lot.** A turn of the game takes 1.5 ms in the VM, so 1,000 turns in a test take 1.5 seconds. As a native program, it is about 12 times as fast.
- **Compiling one very long function** takes too long: with 600 statements that each start a transaction, 11 seconds in a debug build.

## Choices

**Only what these programs needed.** Whatever would only be nice is not in here, such as turning a List around. Each new way to write something is one more to know when reading.

**`from` stands in the enum, and is not found out by the compiler.** If each variant with an `sql.Error` counted, adding a second one would break functions far away. This way, somebody has decided it.

**No default for an Option, such as `value.or(8080)`.** It was only needed 3 times, and `match` does it in one line.

**`Plain` has to be written.** If every struct with only numbers were copied by itself, adding a List to it would change what many lines mean.

**No functions as values just for sorting.** They come in 0.5, for more than this. `is_before` works without them, and the order is in the type to which it belongs.
