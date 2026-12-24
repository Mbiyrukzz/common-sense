# Databases

*Status: proposed. Nothing of this is implemented.*

Most backends keep their data in a database. This document says how a program uses one, how simulated runs can still
repeat everything exactly, and in which order to build it. It starts with SQLite, and PostgreSQL follows with the same
functions. [Choices](#choices) gives the reasons.

## Example

```
import std/http
import std/sql

struct Item: sql.Row + ToJson {
    name: String
    count: Int
}

struct Order: FromJson {
    id: String
    item: String
    count: Int
}

fn tables() -> List<Sql> {
    return [
        sql"create table items (name text primary key, count int not null) strict",
        sql"create table orders (id text primary key, item text not null, count int not null) strict",
    ]
}

// Takes something from the stock and keeps the order. Both happen, or neither.
fn buy(db: sql.Database, order: Order) -> Result<Bool, sql.Error> {
    let change = db.begin()?
    let known: Option<Int> = change.first(sql"select 1 from orders where id = ${order.id}")?
    match known { Some(_) => return Ok(true), None => {} }

    let sold = change.run(sql"
        update items set count = count - ${order.count}
        where name = ${order.item} and count >= ${order.count}")?
    if sold == 0 { return Ok(false) }

    change.run(sql"insert into orders values (${order.id}, ${order.item}, ${order.count})")?
    change.commit()?
    return Ok(true)
}

struct Shop: http.Service {
    db: sql.Database

    fn answer(self, request: http.Request) -> http.Response {
        if request.is("GET", "/items") { return self.items() }
        // ...
        return http.text(404, "there is nothing here")
    }

    fn items(self) -> http.Response {
        let found: Result<List<Item>, sql.Error> = self.db.all(sql"select * from items order by name")
        return match found {
            Ok(items) => http.json(200, items)
            Err(error) => {
                print(error)
                return http.text(503, "try again later")
            }
        }
    }
}

fn main() {
    match sql.open("shop.db", tables()) {
        Ok(db) => { let _ = http.serve(8080, Shop { db: db }) }
        Err(error) => print("cannot open the database: ${error}")
    }
}
```

The last request for the same tea gets an `Ok(false)`, and one that is sent twice changes nothing the second time.

## Queries

`sql"..."` is a new kind of literal, with the type `Sql`. It can go over several lines. What is in `${...}` never becomes a
part of the query. It goes to the database separately, as a value:

```
let name = "'; drop table items; --"
db.all(sql"select * from items where name = ${name}")       // looks for an item with this strange name
```

There is no way to turn a String into an `Sql`. So a program that lets others change its queries does not compile:

```
let query = "select * from items where name = '${name}'"
db.all(query)                                               // error: this is a String, not an Sql
```

An `Sql` can be a part of another one, and `+` joins two. So queries can still depend on something:

```
let order = match by { Name => sql"name", Count => sql"count desc" }
db.all(sql"select * from items where count > ${least} order by ${order}")
```

A List in `${...}` stands for several values, as in `where name in ${names}`. It can be empty.

## A database

| Call | Gives |
|---|---|
| `sql.open(path, steps)` | the SQLite database in this file, which is made if it is not there |
| `sql.memory(steps)` | a new one that only exists as long as the program uses it |
| `db.all(query)` | a List with all rows |
| `db.first(query)` | the first row, as an Option |
| `db.run(query)` | how many rows were changed |
| `db.begin()` | a [transaction](#transactions) |

- All of them give a `Result<..., sql.Error>`.
- A Database is like a Channel: a copy of it is the same database, and all tasks can use it. While one waits for an answer,
  the others go on.
- What `all` and `first` give follows from where the result goes, as with [`from_json`](json.md).
- The rows have to fit into the memory of the program, which `--memory` limits. For large tables, use `limit`.

### Rows

A row can be a struct with `sql.Row`, for which the compiler writes the code. It then takes each field from the column with
the same name. Other columns are ignored. A column that is missing is an error, even if there are no rows at all, so the first
run shows it. If there is only one column, a row can also be a plain value such as an Int.

| Type | In SQLite | In PostgreSQL |
|---|---|---|
| Int, Float, String | `int`, `real`, `text` | the same, in all sizes |
| Bool | `int`, 0 or 1 | `boolean` |
| Decimal | `text` | `numeric` |
| Date | `text`, `2026-12-24` | `date` |
| Time | `text`, `2026-12-24T09:30:00.000000Z`, so that the order is right | `timestamptz` |
| Json | `text` | `jsonb` |
| an enum without values | `text`, as in [JSON](json.md#what-becomes-what) | `text` |
| `Option<T>` | `null`, or the value | the same |

SQLite has no exact numbers with a point. A Decimal keeps all its digits there, but SQLite cannot add or compare them. For
that, use whole cents in an `int`. Reading a `real` as a Decimal is an error, because some digits may already be gone.

### Tables

`steps` is a List of changes that lead to the tables that the program needs. The database remembers which it has had. `open`
carries out the new ones, all or none, before the program gets the database:

```
fn tables() -> List<Sql> {
    return [
        sql"create table items (name text primary key, count int not null) strict",
        sql"alter table items add column price text",       // came with the second version
    ]
}
```

- New steps go at the end. If one was changed after it ran, `open` gives an error that says which.
- If the database has had more steps than the program knows, the program is too old for it, and that is an error as well.
- Tables have to be `strict`. Otherwise, SQLite puts a text into a column for numbers without a word.
- Foreign keys are checked. In SQLite, this is off unless somebody asks for it.

### Transactions

What a transaction does is only there for others after `commit`, and then all of it at once. If a transaction ends without a
`commit`, nothing has happened. So `?` and an early `return` are always safe:

```
let change = db.begin()?
change.run(sql"update accounts set balance = balance - ${amount} where id = ${from}")?
change.run(sql"update accounts set balance = balance + ${amount} where id = ${to}")?
change.commit()?
```

- It has `all`, `first` and `run` like a Database.
- `commit` takes the transaction, so the compiler finds everything that uses it afterwards. It cannot be copied.
- A function that never commits a transaction, and does not give it to another one either, is an error.
- It also ends if its task is stopped, for example because a request took too long.
- A function that takes a `sql.Database` does something whole. One that takes a `sql.Transaction` does a part of something larger.
- Transactions behave as if one ran after the other. In SQLite this is really so, and `begin` waits for its turn.

### Errors

```
enum Error {
    Exists(String)       // there is one already, where only one can be
    NotAllowed(String)   // another rule of the table forbids it
    Again(String)        // others were in the way. Nothing has happened, and trying again can help
    NotSent(String)      // there is no connection. Nothing has happened
    NoAnswer(String)     // the connection broke, and nobody knows whether it has happened
    Failed(String)       // anything else, such as a wrong query. Nothing has happened
}
```

- Each of them calls for something else. `Exists` is often a 409, `NotAllowed` a 400, and `Failed` a mistake in the program.
- The Strings say why, such as `users.email`. They contain no values.
- `NoAnswer` is like that of [HTTP](http.md#sending-requests), and only happens with PostgreSQL. As there, an id for each order
  makes it safe to try again.
- A call waits at most 10 seconds for others, and then gives `Again`. After an error, a transaction only takes a new one:
  everything else gives the same error again.
- `Ok` from `commit` or `run` means that it is on the disk, even if the power fails right afterwards.

## Simulated runs

With `--now`, `--seed` and `--seeds`, a program works with a copy of its database, in a temporary folder. So each seed starts
with the same data, and nothing changes the real file. At the end, `cns` lists it with the other files that would have changed.

The usual test makes a database of its own:

```
fn main() {
    let db = match sql.memory(tables()) { Ok(db) => db, Err(_) => return }
    let _ = db.run(sql"insert into items values ('tea', 10)")
    scope {
        for i in 0..4 { let _ = spawn buy(db, Order { id: "order ${i}", item: "tea", count: 3 }) }
    }
    let left: Result<Option<Int>, sql.Error> = db.first(sql"select count from items")
    match left { Ok(count) => match count { Some(count) => assert(count == 1), None => assert(false) }, Err(_) => assert(false) }
}
```

- Each call takes a millisecond, in which others can go on. If `buy` first read the count and then wrote a new one without a
  transaction, `--seeds` would find that.
- `random()`, `current_timestamp` and `'now'` in a query follow the seed and the clock of the run.
- With `--faults`, some calls give `Again`, `NotSent` or `NoAnswer`, whatever the database can really do. After a `NoAnswer`,
  a commit has happened in some runs and not in others.

## PostgreSQL

`sql.connect(url, steps)` gives the same Database, for a server. The types, errors and functions are those above.

- The queries are for this server. A program that uses `jsonb` does not run with SQLite, and nothing hides that.
- Transactions are `serializable`. With the level that PostgreSQL has by default, two of them can read the same count, and
  one sale gets lost. Now one of the two gets an `Again`.
- Connections are kept and used again, up to 10 at a time. Others wait for one.
- For a server on another computer, the connection has to be encrypted, with a certificate that is right.
- The password should not be in the source. `Env.get("DATABASE_URL")` reads it from the environment, and gets the effect
  `env`, as the [design for effects](effects.md#which-effects-there-are) says. That is a step of its own.

**In simulated runs**, there is no copy of PostgreSQL to put into `cns`. So the tests use a real one, which
`cns run --seeds 1000 --postgres postgres://localhost` names. For each seed, `cns` empties a database there that it has made
for this. As only one task uses it at a time, the seed still decides about everything:

- If a query waits for another transaction, `cns` asks the server for whom, and lets the others go on.
- If transactions wait for each other in a circle, `cns` ends the last one.

## Effects

Using a database is an effect of its own: `sql`. `open` also has `fs`, and `connect` has `net`. So a package that gets a
Database from the project needs `allow = ["sql"]`, but cannot open files or connections. This replaces what the [design
for effects](effects.md) says, where databases are a part of `net`.

## What this does not do

- It does not make objects out of tables, and writes no queries. SQL is a good language for that already.
- It does not check queries when compiling. A wrong name in one is a `Failed` when it runs. This is the next thing to build after
  these steps: `tables()` has no effects and no parameters, so `cns check` can run it, and ask SQLite about each query.
  Preparing a query with a join takes 67 µs.
- Images and other bytes need a type that does not exist yet.
- Rows arrive all at once, not as a stream.
- With SQLite, only one computer can use the database.

## Choices

**SQLite first.** It is a library, so each seed can have a database of its own, and a program needs nothing but `cns`. The tests
then use exactly what runs later. For one server, it is also enough: many services never need more. PostgreSQL comes
second and not instead, because a simulated run with it needs a server and took about 40 times as long.

**Not a database of our own.** It could keep structs without any SQL. But people trust a database only after many years, and other
programs could not read the data.

**A literal for queries.** With a function such as `db.all("... where name = ?", [name])`, the values and their places can
get mixed up, and `"... ${name}"` still compiles. Here the safe way is the shortest one, and the other does not exist. The
price is that a program cannot get a query from a file. If somebody needs that, it can be added under a name that is
easy to find.

**A Transaction is a value.** Functions cannot be passed on, so a block such as `db.transaction { ... }` would need a new
kind of statement, and the question what `return` and `?` do inside. With a value, the rules for ownership answer it.

**Undone unless committed.** The opposite would commit half of a change whenever a `?` leaves the function. Forgetting
the `commit` is the mistake that remains, and the compiler finds most of these.

**The strictest order of transactions.** In a test with four customers and random transactions, PostgreSQL's default lost a sale
in 55 of 60 runs, and `serializable` in none. The price is an `Again` now and then, after which the program has to try
once more.

**The tables are a part of `open`.** So no program can start with tables that do not fit to it, and no tool has to run before.

**A row type says so.** It is the same rule as for [JSON](json.md#choices). A type for rows is often not the one for requests:
the first can have a password, and the second must not.

**On the disk before `Ok`.** SQLite can also answer sooner, and lose the last changes if the power fails. For an order that was
confirmed, this is not right. It costs 9 to 20 ms for each commit on my laptop, but several can share one.

**An effect of its own.** If it was a part of `net`, a package that only keeps orders could also send them somewhere.

## In the compiler and the VM

- `Sql` is a built-in type: a List of texts, and one of values. `Database` and `Transaction` are objects like a Channel. When
  the last reference to a transaction is gone, the VM tells the `Host` to undo it. As there is no garbage collector, that is
  at once, and also when a task is stopped.
- The VM knows databases only as a part of its `Host`, like files and the network. So it still depends on nothing.
- SQLite comes with the crate `rusqlite`. It makes `cns` 2.3 MB larger, and the first build about two minutes longer. The
  workspace keeps its rule against `unsafe`, but SQLite itself is written in C.
- In a real run, SQLite has a thread for changes and up to four for reading, so a long query does not hold up other tasks.
  Reading never waits for changes. A query by its key takes 10 µs, and 70 µs with the way to another thread and back.
- If a task is stopped, so is its query. I tried this with one that never ends.
- Each commit has to reach the disk. One after the other, that made 51 per second here. If those that wait share a commit, it
  was 839 for 10 at a time, and 8,000 for 100. Each still succeeds or fails on its own.
- A simulated run uses real files in a temporary folder, without waiting for the disk. A database in memory would be the
  obvious way, but there nobody can read while a transaction is open, so it would behave differently. With three
  tables and ten queries, a seed takes 1.7 ms.
- In queries, `random()` and the functions for dates can be replaced by our own. I tried this with `random()`,
  `current_timestamp`, also as the default of a column, and four that take `'now'`.
- For PostgreSQL, I wrote a small client, and let the seed choose the order of random transactions in four tasks. Of 180 runs, each
  came out exactly the same a second time, although a transaction had to wait in 128 cases. A run took 60 to 70 ms.
- The examples here compile today with a stand-in for `std/sql`, except for `sql"..."`, the two traits, and `?` where it has to
  pass on a type.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts. The [first step for
JSON](json.md#steps) comes before them.

1. `sql"..."`, `sql.open` and `sql.memory` with their steps, `all`, `first`, `run`, `sql.Row`, and the effect `sql`, in simulated
   runs. A real run says that it is not supported yet. *Test:* random queries give the same as the SQLite of Python. Every
   text arrives as it was, whatever is in it. The real file never changes, and each seed starts the same.
2. Transactions. *Test:* random transfers between accounts keep their sum with every seed. If a task is stopped at any
   point, nothing is left half done. A program that forgets the transaction is found.
3. Real runs, with threads and shared commits. *Test:* the same results as in simulated runs. The program is killed at random
   moments under load: everything that got an `Ok` is there afterwards, and nothing is there by half.
4. `--faults` for databases. *Test:* a program that gives up after `Again`, or repeats a payment after `NoAnswer`, is found.
5. `Env.get` with its effect `env`, and `sql.connect` for PostgreSQL. *Test:* random programs give the same with both
   databases. Connections break after every byte, and `NoAnswer` and `NotSent` are always right.
6. Simulated runs with a real PostgreSQL. *Test:* as in 2 and 4, and random programs give the same twice for each seed, also on
   a computer that is busy.

Left for later: checking queries when compiling, bytes, streams of rows, transactions that only read, MySQL and MariaDB,
and a program that ends at a random moment in a simulated run and starts again.
