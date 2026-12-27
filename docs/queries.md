# Checking queries

*Status: approved. The [steps](#steps) say what is implemented.*

A wrong name in `sql"..."` is only noticed when the query runs. If no test gets there, a customer does. This document says how the compiler can find such mistakes, and
what it cannot find. [Choices](#choices) gives the reasons.

## Example

```
import std/sql

struct Item: sql.Row {
    name: String
    price: Decimal
}

fn tables() -> List<Sql> {
    return [sql"create table items (name text primary key, count int not null, price text) strict"]
}

fn count(db: sql.Database, name: String) -> Result<Option<Int>, sql.Error> {
    return db.first(sql"select cuont from items where name = ${name}")
}

fn all(db: sql.Database) -> Result<List<Item>, sql.Error> {
    return db.all(sql"select * from items order by name")
}

fn main() {
    match sql.open("shop.db", tables()) {
        Ok(db) => serve(db)
        Err(error) => print(error)
    }
}
```

```
$ cns check shop.cns
[E0801] Error: this query does not work: there is no column `cuont`
    ╭─[ shop.cns:13:32 ]
 13 │     return db.first(sql"select cuont from items where name = ${name}")
    │                                ──┬──
    │                                  ╰──── did you mean `count`?
────╯
[E0802] Error: `price` can be null here, but it is a Decimal
    ╭─[ shop.cns:17:19 ]
 17 │     return db.all(sql"select * from items order by name")
    │                   ───────────────────┬───────────────────
    │                                      ╰──── the column `items.price` allows null
    │ Help: make the field an `Option<Decimal>`, or the column `not null`
────╯
2 errors
```

The second one is the worse of the two. It works in every test, until the first item without a price is in the table.

## What it finds

| Mistake | Such as |
|---|---|
| The database does not take the query | a wrong table, column or function, a mistake in the grammar, two values for three columns |
| The query cannot be used here | `begin`, or what [others would notice](databases.md#what-a-query-cannot-do) |
| The wrong call | `run` for a query that gives rows, `all` or `first` for one that gives none |
| A field without a column | `price` in the struct, but not in the `select` |
| A type that never fits | a text column for an `Int` |
| `null` without an Option | a column that allows it, a `left join`, or `sum(count)`, which is `null` if there are no rows |
| A value that does not fit into its column | `insert into items (count) values (${name})` |
| Steps that do not work | a `create table` that is wrong, or not `strict` |

All of these are errors like any other. So `cns run`, `cns test` and `cns build` show them too, and an editor while typing. What a query does with rows that are really there, such as
finding none, is for tests.

## Which tables

The compiler looks for each `sql.open`, `sql.memory` and `sql.connect` in the program and its tests, and carries out their steps in a new database in memory. This only works if the
steps are the same in every run: a List, or what a function without [effects](effects.md) gives, such as `tables()`, also by way of a `let`.

- If there are several databases, a query has to work with one of them. The compiler does not follow which one a function gets.
- **Tables come from the steps.** If a program makes one with `db.run`, a query that uses it is an error. It belongs in a step.
- With `[]`, `sql.open` and `sql.connect` say nothing about the tables. Then a query can be right, and is not checked.
- If other programs make some of the tables, a step can say what they look like: `create table if not exists users (...)`. It does nothing if they are there. In a test, it makes them.

## Which queries

Those that are written directly in the call are always checked, and also those that a function puts together itself:

```
var query = sql"select * from items where count > ${least}"
if only_tea { query += sql" and name = 'tea'" }
let order = match by { Name => sql"name", Count => sql"count desc" }
db.all(sql"${query} order by ${order}")
```

Here, these are four queries, and each has to be right. From 100 on, and if a part comes from another function, the query is not
checked. In this project, about 9 of 10 queries are written directly in the call.

- What happens in a loop counts not at all, once, and twice if that makes another query. So a missing comma between two rows is found. If the number of rounds is written in the program,
  it is exactly this one.
- The same condition goes the same way each time, and a variable such as `has_where` or `is_first` has the value that it would really have.
- If two conditions have to do with each other in another way, such as `is_big(count)` and `count < 2`, the compiler does not know whether both can be true. A mistake that needs both is
  no error then, but `cns check` lists the query as not checked.

`cns check` says what it could not check:

```
$ cns check
no errors
not checked: 2 of 31 queries
    they depend on the run: src/report.cns:12, src/report.cns:40
```

In a project, `cns check` and `cns test` look at all its files. For `cns run` and `cns build`, the functions in the first file count, and all that they use. In a package, this is always so.
Nobody knows for which database the others are.

## PostgreSQL and MySQL

`cns` has no copy of these in it, so checking takes a server, as with [simulated runs](databases.md#postgresql-and-mysql):

```
$ cns check --database postgres://postgres:secret@localhost:5432
no errors
```

- It makes a new database there, carries out the steps, asks about each query, and removes the database again. `cns test --database` does the same before it runs the tests.
- Without `--database`, `cns check` says how many queries were not checked, and why.
- The server is only asked, and no query runs. Otherwise, one with `pg_sleep` or `pg_terminate_backend` would really do that. So some mistakes stay hidden:

| | SQLite | PostgreSQL | MySQL |
|---|---|---|---|
| Wrong names, grammar, fields without a column, types of columns | yes | yes | yes |
| A column that allows `null`, in a query without a condition | yes | yes | yes |
| The same with `where`, `having` or a view | yes | no | no |
| `null` from `sum` and others like it, as there may be no rows | yes | yes | yes |
| `null` from a `left join` | yes | no | yes, without a condition |
| A value that does not fit into its column | yes | yes | no |
| `where count = ${name}` with a String | no | yes | no |

Both servers only know what the table allows. For `select price from items where price is not null`, MySQL still says that `price` can be `null`. An error there would be a wrong alarm, so the
compiler says nothing about `null` in a query with a condition. PostgreSQL also says which type each `${...}` should have, and MySQL does not.

Neither of them says anything about `sum(price)`. But without a `group by`, it is always one row, and `null` if nothing is left to add. So this is certain with a condition too, and the
compiler reads it from the query itself.

## What this does not do

- With SQLite, `where count = ${name}` just finds nothing if `name` is a String. SQLite does not say so.
- It does not say whether a text in a column is a date, JSON, or a name of an enum. It only knows that it is a text.
- It does not know the tables of a database that is already there, only those of the steps.
- In an editor, queries for a server are not checked. That would need a server all the time.
- A List in a query can have any number of values. So `insert into items values ${row}` can be right, and a wrong number of values is not found if there is a List.
- A `.csbc` file is not checked again, as the source is not there any more.

## Choices

**The database itself is asked.** Knowing SQL as well as SQLite does would be more work than the whole compiler, and still not be the same. This way, the answer is that of the real
run, with every function and every rule. The price is that PostgreSQL and MySQL need a server.

**No wrong alarms.** An error stops the whole program, so it has to be certain. If something is only likely, the compiler says nothing. There are four rules for which a program can
work today and be rejected then. All of them can be followed with a small change:

| Rule | Why | In this project |
|---|---|---|
| Tables come from the steps | otherwise, nobody but the running program knows them | 1 of 126 queries |
| A column that allows `null` needs an Option | the table says that it can happen | 2 queries, both in tests |
| A String does not fit into an `int` column | SQLite takes `"5"`, but not `"five"` | only where a test does it on purpose |
| A function that puts a query together works with all its arguments | whoever calls it next year does not know that the List cannot be empty | none |

**Trying queries out, and not only asking about them.** For `sum(count)`, SQLite says neither the type nor that it can be `null`. But if the compiler runs the query, both can be
seen. This also answers what no simple rule could: `select price from items` can give `null`, and with `where price is not null` it cannot.

**Not a list of all tables in a file of its own.** Other tools read the tables from a real database and keep that in a file. Such a file can be old. The steps are already in the program,
and `open` makes sure that the real database has had them.

**No way to turn it off for one query.** For tables of others there is a step, and a query that is put together in two functions is not checked anyway. If this is not enough, somebody will
say so.

**Several databases, and no types for them.** With `sql.Database<Shop>`, the compiler would know which one a function gets. But every function would have to say so, and nearly all
programs have one database.

## In the compiler

- **The steps.** The compiler makes a hidden function for each set of steps, as it does for a test. The VM runs it with little memory, a limit for how long it takes, and a `Host` that has
  nothing. As it has no effects, it can only calculate. This is also true for a package, and in an editor for a project from somebody else.
- **The queries.** They are found in the program after it was checked, when all types are known. A `${...}` with an `Sql` is a part of the query, and any other is a value of
  a known type.
- **The first look.** SQLite prepares the query. That finds wrong names, and gives the type of each column that comes from a table. For many mistakes it also says where they are, down to the word.
  For `no such table`, it does not, so the compiler looks for the name in the query.
- **Trying it out.** The compiler makes up a row for each table that the query needs, and for those that these refer to. It runs the query with all of them, then without one of the
  tables, and with `null` in one column, for each that allows it. Everything is undone after each try. For a `${...}`, there is a value of its type that is also in the rows, so
  that `where name = ${name}` finds something.
- **The rows keep all rules of the tables.** If one breaks a `check`, other values are tried in it, such as those that are written in the `create table`. The compiler looks for conditions such
  as `state = 'paid'` in the query, and in its views, and puts that into the row. This only decides how much it finds. As each state is one that the tables allow, whatever it sees can happen.
- **`null` only counts if the same rows gave a value before.** `date(${text})` can be `null` because the made-up text is no date, so this says nothing. If there is no value at first, there are up
  to seven more rounds, with two rows for each table or with other values. Only for a column that comes from a table as it is, any `null` counts.
- **A type only counts if none that was seen fits.** For a column that comes from a table as it is, the table says it, also if there are no rows.
- An error in such a try only counts if it is about a text for a column with numbers, or a table that is not `strict`. All others, such as `malformed JSON`, come from the values that the
  compiler has made up.
- Two `${...}` with the same variable always get the same value.
- **Queries in several parts.** The compiler goes through the function without running it. What comes from outside is unknown, but always the same, and everything else has its value. At each
  condition that has to do with a query, it goes on with both ways, and remembers what it has decided. Ways that no later statement can tell apart become one again. So a function
  with sixty conditions that each add 1 to a number has 61 ways at the end, and not 2 to the power of 60.
- **Only what can happen counts.** A mistake on such a way is an error if every decision on it stands alone, or if the others have left the function. If two of them look at the
  same value and could be against each other, it only counts if a `sql"..."` in the query has no way on which it is right. Then one of them happens anyway.
- It stops if there is too much of it: from 100 ways or 1000 parts in a query on, and after 50,000 steps. The worst function that I could think of takes 0.2 seconds and 18 MB.
- A query without an end is stopped, and counts as fine. All tries of a query together have a limit too. If the steps fill a table with many thousands of rows, this ends the first try, and
  the compiler only knows the types that the table says.
- **How much it finds.** In the test with random tables, the compiler rejects about 380 of 1920 queries, and each of them goes wrong with some random rows. It misses about 25 that go wrong
  as well, nearly all with conditions that nobody would write. For 60 more, `null` depends on what is in the columns, and there it says nothing on purpose.
- **I tried this** with a prototype outside of the compiler, with the SQLite that `cns` has, and 126 queries from this project that a script could find. SQLite did not take 14 of them: 8 are for
  PostgreSQL or MySQL, 4 were misread by the script, one is wrong on purpose, and one uses a table that a query had made.
- Of 16 queries that I wrote to try out `null`, 14 were judged right. Two were missed: in one, the made-up row broke a `check`, and in the other, a new row had the same key as the made-up one.
  None was wrongly an error.
- **It is fast.** Making four tables with a row in each takes 0.3 ms. Preparing a join takes 7 µs, and preparing and running one 10 µs. So 50 queries should take about 2 ms in all.
  Measured with step 1: `cns check` takes 7 ms instead of 5 for a program with 50 joins, and 26 instead of 21 for 500. Trying them out in step 2 takes longer, as there are several
  tries for each: about 15 ms and 90 ms. Queries in several parts cost as much as others: 50 functions that can make 600 of them take 95 ms. The worst that I could think of takes 16 ms for one query: a join of six tables with 48 columns that allow `null`, and a column that never has a value.
  With a server, `cns check` takes 80 to 130 ms, nearly all of it for the new database, and up to 180 ms with 500 joins.
- **Servers.** PostgreSQL gets each query with `Parse` and `Describe`, and MySQL with `COM_STMT_PREPARE`, as in a run. Both answer with the columns and where they come from, and never carry
  anything out. PostgreSQL also says at which character a mistake is. MySQL gives the rest of the query from there, or only a name. PostgreSQL can translate its messages, so the compiler
  only looks at the codes. MySQL sends them in English, so names can be taken from them.
- **What the compiler leaves out there.** Nothing is said about `null` if there could be a reason why it never happens: a condition, a `check` that has to do with the column, a trigger, or for
  a `left join` a foreign key from the other table. MySQL only chooses a type for some expressions with a `${...}` when they run. Then the type is left out too.
- `${name}::int` in PostgreSQL says that there is a number in the text, so it is no error. Without it, a String is always one there, although `"5"` would work.
- **If a server stops answering,** the check ends with that as its error. Whatever it did not hear is never shown as right.
- The new database gets the same name as in a simulated run. If `cns` is killed, the next one that uses the server sees that nobody is there any more, and removes it.
- [`cns lsp`](editor.md) then runs a part of the program, which it never did before. Its document says what that part can do. The steps are the larger risk: a sort in SQLite
  can write gigabytes into a file, although the database is only in memory. So `cns lsp` and `cns check`, which never open a real database, give SQLite a limit for all of its memory, and
  no files. In the VM, the budget counts instructions and not how long each one takes, so there is little memory for them to go through.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. *Done.* SQLite, for queries written directly in the call: the steps, wrong queries, the wrong call, and fields without a column. In all commands and in editors. *Test:* random queries,
   right and wrong ones. What is rejected is a `Failed` when it runs, and what is a `Failed` because of a name is rejected. All programs in this project still compile.
2. *Done.* Types, `null`, and values that do not fit. *Test:* random tables and structs, filled with random rows. What is rejected goes wrong with some of these rows. The test also counts what
   goes wrong and was not rejected, which has to be rare.
3. *Done.* Queries that a function puts together. *Test:* random functions, which note each query they really make. The compiler knew all of them, or says that it did not check. What it
   calls certain has really been there too. In 6480 such functions, this was true for all that came out after at most two rounds of a loop. Of these, it was certain about half, although
   the conditions in there are far more tangled than what somebody would write.
4. *Done.* PostgreSQL and MySQL with `--database`. *Test:* as in 1 and 2, with both servers. The same program is checked and then really runs, once with full tables and once with empty ones.
   In 19,200 random queries, each one that was rejected goes wrong, unless no row shows it, and each wrong name was found. What was missed is what the
   table [above](#postgresql-and-mysql) leaves out. Nothing is left behind there, also if `cns` is killed.
