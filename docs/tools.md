# Tests and formatting

*Status: implemented. How to use it is in the language reference, under [Tests](language.md#tests) and [Formatting](language.md#formatting).*

Without `cns test`, a test is a program with its own `main`. Somebody has to know which files are tests, start each of them with `--seeds`, and compare
what comes out. This document says how `cns test` does that. It also says what `cns fmt` does to a file. [Choices](#choices) gives the reasons.

## Tests

```
import std/sql

pub fn sell(db: sql.Database, item: String) -> Result<Bool, sql.Error> {
    let sold = db.run(sql"update items set count = count - 1 where name = ${item} and count > 0")?
    return Ok(sold == 1)
}

test "the last one is only sold once" {
    let db = sql.memory(tables())?
    db.run(sql"insert into items values ('tea', 1)")?
    scope {
        let both = [spawn sell(db, "tea"), spawn sell(db, "tea")].wait_all()
        assert(both[0]? != both[1]?)
    }
}
```

```
$ cns test
shop: the last one is only sold once ... ok
orders: an order that arrives twice counts once ... stopped with seed 27
[R0021] Stopped: `left == 9` is false
  in test "an order that arrives twice counts once" (src/orders.cns:88:5)
To repeat it, use: cns test --seed 27 "an order that arrives twice"

1 of 2 tests was stopped
```

- `test` is followed by a name and a block. It stands next to functions, in any file in `src`. So it can use what is private in that file. A larger
  test can have a file of its own, such as `src/shop_test.cns`.
- `test` is only a special word in this place. A function can still have this name.
- `cns run` and `cns build` leave tests out. `cns check` looks at them too. What only a test does is no effect of the package.
- In a test, `?` also works with every `Err`: it stops the test and shows the error. Outside of tests, nothing changes.
- A test has passed when its block has ended. It fails if something stops it, as with `assert`, or if a task is still stuck.

### Running them

| Command | Runs |
|---|---|
| `cns test` | all tests of the project, but not those of packages that it uses |
| `cns test "arrives twice"` | those with this in their name |
| `cns test src/orders.cns` | those in this file |

- Each test is a simulated run of its own, as with `--seeds 100`. Nothing real changes: files and databases are copies, and requests only reach
  servers in the test itself.
- A test in which the seed decides nothing, as it has no tasks and nothing random, only runs once. So hundreds of small tests take no time.
- `--seeds <n>` tries more, `--seed <n>` repeats one, and `--database`, `--memory` and `--budget` are as for `cns run`.
  With `--database`, the [queries for a server](queries.md#postgresql-and-mysql) are also checked before the first test starts.
- A test stops at its first seed that fails. The others still run, on all cores. The order of the output is always the same.
- The exit code is 0 if all have passed, 1 if the code has errors, and 3 if a test was stopped.

### With faults

Most tests expect that a request arrives. So `--faults` for all of them would only show that it did not. A test says itself that it can deal with that:

```
test "nobody pays twice" with faults {
    ...
}
```

It then runs with `--faults`, and with 1,000 seeds, as faults are rare.

## Formatting

`cns fmt` writes all files in `src` in the same way, and `cns fmt orders.cns` only this one. `cns fmt --check` changes nothing. It names the files that would be
different, and gives the exit code 1 if there are any.

- **It keeps your line breaks.** A block on one line stays there, and a List with one element in each line too. It never joins two lines or breaks one.
- It decides about everything else: four spaces for each level, one space around operators and after commas, none before them, and at most one empty line
  in a row. Nothing is left at the end of a line, and a file ends with one line break.
- Comments stay as they are. If several lines in a row have one at the end, these start in the same column.
- What is in a String, `sql"..."` or a comment never changes.
- A file with an error in its grammar stays as it is, and the error is shown.

After formatting, `cns` reads the result again. If that is not exactly the same program with the same comments, the file stays as it was, and this is a mistake in `cns`.

There are no options. If each project could choose, there would be something to discuss in each project.

## What this does not do

- Tests cannot be in a `.csbc` file, and are never native programs. The VM finds mistakes that depend on the order, and native programs do the same as the VM.
- There is nothing to replace parts of a program in a test. A trait, or a service in the same test, does that already.
- `cns fmt` does not sort imports, and does not change what is written, such as `x = x + 1`.
- Measuring how fast something is, or which lines the tests have reached, can come later.

## Choices

**A word in the language, and not a name such as `test_order`.** A name for a test is a sentence: it says what has to be true. With functions, the compiler would have to
guess which ones are only for tests, and `cns effects` would count what they do.

**Next to the code, and not only in a folder `tests`.** A test can then use private functions. A folder of its own would need everything it tests to be `pub`.

**100 seeds without being asked.** The language is there to find mistakes in the order. If this needed an option, most people would never see one. With 100 seeds, a test
with tasks takes some milliseconds.

**`?` stops a test.** Without it, half of a test is a `match` whose other half says `assert(false)`. The tests of `examples/stock` were like this.

**Line breaks are the author's.** A formatter that decides about them has to break long lines well, and that is most of the work in others. Go does it like this, and people are happy
with it. The programs in this project hardly changed.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts. All are *done.*

1. `test` in the language, and `cns test` with names and files. *Test:* each kind of mistake that `cns run --seeds` finds is found in a test, with the same seed.
   Programs with tests give the same bytecode as without them.
2. Many cores, and only one run where the seed decides nothing. *Test:* the output is the same with one core and with many. Tests that only look as if the seed decided nothing are
   still tried with all seeds.
3. `with faults`. *Test:* `examples/stock` gets its tests in this form, and both mistakes that people can put into it are still found.
4. `cns fmt`. *Test:* every program in this project, and random ones with random spaces and comments, are the same program afterwards. Formatting twice changes nothing more.
