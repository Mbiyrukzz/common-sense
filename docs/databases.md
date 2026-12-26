# Databases

*Status: approved. The [steps](#steps) say what is implemented.*

Most backends keep their data in a database. This document says how a program uses one, how simulated runs can still
repeat everything exactly, and in which order to build it. There are three databases from the start, all with the same
functions: SQLite, PostgreSQL and MySQL. [Choices](#choices) gives the reasons.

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
    let is_known = match known { Some(_) => true, None => false }
    if is_known {
        // The first one can still be on its way to the disk.
        change.commit()?
        return Ok(true)
    }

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

A List in `${...}` stands for several values, as in `where name in ${names}`. It can be empty. It comes with brackets, unless the
query has some around it.

`= ${value}` finds nothing if the value is `None`, as this is `null`. This is how SQL works, and `is ${value}` does what one
may expect.

## A database

| Call | Gives |
|---|---|
| `sql.open(path, steps)` | the SQLite database in this file, which is made if it is not there |
| `sql.memory(steps)` | a new one that only exists as long as the program uses it |
| `sql.connect(url, steps)` | one on a [server](#postgresql-and-mysql), with PostgreSQL or MySQL |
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

| Type | In SQLite | In PostgreSQL | In MySQL |
|---|---|---|---|
| Int, Float, String | `int`, `real`, `text` | the same, in all sizes | the same, in all sizes |
| Bool | `int`, 0 or 1 | `boolean` | `boolean` |
| Decimal | `text` | `numeric` | `decimal` |
| Date | `text`, `2026-12-24` | `date` | `date` |
| Time | `text`, `2026-12-24T09:30:00.000000Z`, so that the order is right | `timestamptz` | `datetime(6)`, in UTC |
| Json | `text` | `jsonb` | `json` |
| an enum with `sql.Row` | `text`, as in [JSON](json.md#what-becomes-what) | `text` | `text` or `varchar` |
| `Option<T>` | `null`, or the value | the same | the same |

An enum says `sql.Row` as well, and cannot have values. A struct with `private` fields cannot be a row: the database could have
anything in it. The names behind `as` in a struct are for JSON only. A query can rename its columns itself.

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
- MySQL cannot undo a `create table`. So there, each step counts on its own as soon as it is done. If the program ends in the
  middle of one, the next `open` says that somebody has to look at this step.
- Tables in SQLite have to be `strict`. Otherwise, it puts a text into a column for numbers without a word.
- Foreign keys are checked. In SQLite, this is off unless somebody asks for it. While the steps run, it is off as well, and
  everything is checked at the end. To change a column in SQLite, one has to make a new table and remove the old one. With the keys
  on, that would remove all rows that refer to it, without a word.
- The steps are in a table of their own, `cns_steps`.

### What a query cannot do

These would get in the way of other tasks, or change something outside of the database. So they are a `Failed`:

- `begin`, `commit` and savepoints. For that, there is `db.begin()`.
- `last_insert_rowid()`, `changes()` and tables that are `temp`. In the next query, they could be about something else. For
  the id of a new row, there is `returning id`, and `run` gives the number of changed rows.
- `attach` and `vacuum`, which use other files, and a `pragma` that changes something.
- Placeholders of its own, such as `?`, and more than one query at once.

Each query happens as a whole, also with `insert or fail`, which would keep half of it.

In PostgreSQL, the next query can have another connection. So these are a `Failed` as well:

- `set`, `listen`, `prepare`, `declare` and what goes with them, `set_config()`, and `pg_advisory_lock()` unless it is one with
  `xact`.
- `lastval()` and `currval()`, which could be about the row of another task.
- `copy`, which has a way of its own to send rows.

### Transactions

What a transaction does is only there for others after `commit`, and then all of it at once. If a transaction ends without a
`commit`, nothing has happened. So `?` and an early `return` are always safe:

```
let change = db.begin()?
change.run(sql"update accounts set balance = balance - ${amount} where id = ${from}")?
change.run(sql"update accounts set balance = balance + ${amount} where id = ${to}")?
change.commit()?
```

- It has `all`, `first` and `run` like a Database. `commit` gives the number of rows that were changed in all.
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
- `NoAnswer` is like that of [HTTP](http.md#sending-requests), and happens with a server, or if the disk has an error. As there, an id
  for each order makes it safe to try again.
- A call waits at most 10 seconds for others, and then gives `Again`. After an error, a transaction only takes a new one:
  everything else gives the same error again.
- `Ok` from `commit` or `run` means that it is on the disk, even if the power fails right afterwards. This also goes for what `all` and
  `first` have read. In a transaction, they do not wait for the disk, so all of it is only certain after the `commit`.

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
- `random()`, `current_timestamp` and `'now'` in a query follow the seed and the clock of the run. The time zone of the
  computer does not matter.
- If other programs use the database at that moment, the copy is as it was after one of their changes, and never in the
  middle of one. It is made without SQLite, which would make new files next to the real one.
- The copies are gone after the run. If `cns` was killed, the next run with a database removes what is left.
- With `--faults`, some calls give `Again`, `NotSent` or `NoAnswer`, whatever the database can really do. After a `NoAnswer`,
  a commit has happened in some runs and not in others. It can also still come later, and an answer can be late. The
  [language reference](language.md#calls-that-go-wrong) has the list.

## PostgreSQL and MySQL

`sql.connect(url, steps)` gives the same Database, for a server. The URL starts with `postgres://` or `mysql://`. The types,
errors and functions are those above.

- Transactions are `serializable`. With the level that both have by default, two of them can read the same count, and
  one sale gets lost. Now one of the two gets an `Again`.
- PostgreSQL is careful. With 100 tasks that each changed another row of a small table, 2% of the changes got an error, although nothing was
  wrong. A single query is repeated for up to 10 seconds in this case. Only transactions, `insert ... returning` and the like can give an `Again`.
- Connections are kept and used again, up to 10 at a time. Others wait for one, for 10 seconds at most.
- If a connection breaks before a `commit` has gone out, nothing has happened, so this is `NotSent`. From then on it is `NoAnswer`,
  until the server has said how it went. If a connection was kept and turns out to be gone, a new one takes its place, and nobody
  notices.
- For a server on another computer, the connection has to be encrypted, with a certificate that is right.
- The password should not be in the source. `Env.get("DATABASE_URL")` reads it from the environment, and gets the effect
  `env`, as the [design for effects](effects.md#which-effects-there-are) says.

**The queries are for this one database.** A program that uses `jsonb` only runs with PostgreSQL, and nothing hides that. These
differences are easy to miss:

| | SQLite | PostgreSQL | MySQL |
|---|---|---|---|
| The id of a new row | `returning id` | `returning id` | `select last_insert_id()` in the same transaction |
| `'TEA' = 'tea'` | false | false | true, unless the column says otherwise |
| JSON that comes back | as it was | fields in another order | the same, and `19.90` is `19.9` |
| `create table` in a transaction | can be undone | can be undone | ends the transaction, so this is an error |

**In simulated runs**, there is no copy of these servers to put into `cns`. So the tests use a real one, which
`cns run --seeds 1000 --database mysql://root:secret@localhost` names. For each seed, `cns` makes new databases there, and removes them
afterwards. It does not touch any other. As only one query runs at a time, the seed still decides about everything:

- If a query waits for another transaction, `cns` asks the server for whom, and takes the query back. Its task gets in line, as with
  SQLite. When a transaction is over, the seed decides who tries again.
- If transactions wait for each other in a circle, the last one has to end. `cns` finds that itself, for both servers.
- MySQL removes deleted rows for good at some later time, and until then they can hold up others. So `cns` keeps a
  second connection open that still needs them, until the run is over.
- The servers look after their tables at times of their own, and then find other ways to carry out a query. `cns` turns this off for the
  tables of a run.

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
- `current_timestamp` in SQLite is a text that a Time does not read, `2026-12-24 09:30:00`. The program can give the Time.
- With SQLite, only one computer can use the database.

## Choices

**Three databases from the start.** Most services have PostgreSQL or MySQL already, or will want one. SQLite is a library, so
each seed can have a database of its own, and a program needs nothing but `cns`. A simulated run with a server took about
40 times as long. If only one of them came first, the functions would fit that one, and the others would never feel right.

**No common language for queries.** A layer that makes the three look the same would have to leave out what they are good at,
and still not be right, as the table above shows. Whoever changes the database has to look at the queries.

**`last_insert_id()`, not a function for new ids.** Only MySQL needs it, and has it already. A function of ours would be a
second way to do the same for the other two.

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
in 55 of 60 runs, MySQL's in 142 of 150, and `serializable` in none. The price is an `Again` now and then, after which the
program has to try once more.

**The tables are a part of `open`.** So no program can start with tables that do not fit to it, and no tool has to run before.

**A row type says so.** It is the same rule as for [JSON](json.md#choices). A type for rows is often not the one for requests:
the first can have a password, and the second must not.

**On the disk before `Ok`.** SQLite can also answer sooner, and lose the last changes if the power fails. For an order that was
confirmed, this is not right. It costs 9 to 20 ms for each commit on my laptop, but several can share one.

**An effect of its own.** If it was a part of `net`, a package that only keeps orders could also send them somewhere.

## In the compiler and the VM

- `Sql` is a struct in `std/sql` with a List of texts and one of values, but every program knows its name. Its functions are
  written in the language itself. `Database` and `Transaction` have an object like a Channel. When the last reference to a
  transaction is gone, the VM tells the `Host` to undo it. As there is no garbage collector, that is
  at once, and also when a task is stopped.
- The VM knows databases only as a part of its `Host`, like files and the network. So it still depends on nothing.
- SQLite comes with the crate `rusqlite`. It makes `cns` 2.3 MB larger, and the first build about two minutes longer. The
  workspace keeps its rule against `unsafe`, but SQLite itself is written in C.
- In a real run, SQLite has a thread for changes and up to four for reading, so a long query does not hold up other tasks.
  Reading never waits for changes. A query by its key takes 10 µs, and 70 µs with the way to another thread and back.
- If a task is stopped, so is its query. I tried this with one that never ends.
- Each commit has to reach the disk. SQLite writes it to its log, and a third thread waits until the log is on the disk. That counts
  for all that were written before, so the changes themselves never wait for the disk. Each still succeeds or fails on its own.
- One task alone gets 209 transactions in a second, 100 tasks together 1,778, and 1,000 tasks 2,626. Each of these has three queries. With
  a single query that changes something, it is 6,936 for 100 tasks and 9,717 for 1,000. Reading a row by its key works 18,000 times in a
  second for one task and 100,000 times for 100.
- A service that reads a row for each request and gives it as JSON answers 10,500 of them in a second, measured with `ab` and 100
  connections. Without a query, it is 13,000 with the same tool. If each request is a transaction with two changes, it is 3,500.
  `ab` cannot send many more. With a faster client, `examples/stock` answers 34,000 in a second with a query each, and 44,000 as a
  [native program](native.md#what-i-measured).
- SQLite copies its log into the database now and then, and has everything on the disk by itself before it overwrites anything. I read
  its source to be sure that this fits together with our thread. If somebody always reads, it cannot start again at the beginning of
  the log. So from 64 MB on, changes wait for those that read, for 1 to 4 seconds.
- A simulated run uses real files in a temporary folder, without waiting for the disk. A database in memory would be the
  obvious way, but there nobody can read while a transaction is open, so it would behave differently. With three
  tables and ten queries, a seed takes 1.7 ms.
- In queries, `random()` and the functions for dates can be replaced by our own. I tried this with `random()`,
  `current_timestamp`, also as the default of a column, and four that take `'now'`.
- For both servers, I wrote a small client, and let the seed choose the order of random transactions in four tasks. Of 180 runs
  with PostgreSQL, each came out exactly the same a second time, although a transaction had to wait in 128 cases. With
  MySQL, 5% did not, because of the deleted rows. With new tables and the second connection, all 500 were the same, 200 of
  them on a computer that was busy. A run took 60 to 70 ms with either.
- Now `cns` does this itself. If a program only connects, a seed takes 42 ms with PostgreSQL and 9 ms with MySQL, mostly for the new
  database. With 15 transfers in five tasks, and a sixth task that checks the sums, it is 230 and 170 ms. The servers were in containers and had
  their data in memory.
- PostgreSQL can be looking after the tables of a run when it is over. A user who may only make databases cannot end that, so now and
  then, a database could not be removed. This only came up when the tests ran at full speed. Now a test waits for exactly that moment.
- The protocols of both servers are simple enough for code of our own. The usual crates bring a runtime of their own, with dozens of
  others. For passwords and TLS, `aws-lc-rs` and `rustls` are there already.
- For a server, there is a thread for each connection, up to ten. At first, the plan was to use the event loop that HTTP has. But that is for
  10,000 connections, and here there are ten. With threads, the code for SQLite could stay: a line of calls, and threads that take the
  next one. A program that connects to a server takes up 7.4 MB, twice as much as one with SQLite only, because of TLS.
- Each query goes out in one piece with its values, and with `begin` and `commit` if it needs them. So a change takes one trip to the
  server and back. After an error, the server ignores the rest of the piece, and that includes the `commit`.
- What `all` and `first` ask is only allowed to read. If the server says that this is not enough, it runs again in a transaction, and that is
  committed when the program could read the rows. `run` has the same question the other way round: a query that gives rows is an
  error, and must not change anything. Only the server knows, so the first time, the `commit` goes out after its answer. For
  both, the program remembers what it was.
- With PostgreSQL on the same laptop, and without waiting for its disk, one task gets 6,000 rows by their key in a second, or makes 5,000
  changes, or 1,500 transactions with three queries. With 100 tasks, it is 16,000, 10,700 and 3,800.
- With MySQL, it is 8,000, 6,000 and 2,000 for one task, and 22,000, 14,000 and 4,700 for 100. In its protocol, each command has an
  answer of its own. But several can go out at once, so a change also takes one trip: `start transaction`, the change and `commit`. If
  the change fails, there is nothing to commit.
- For a value without a type, MySQL gives a text, or a number with too many digits. So each value says what it is, as in
  `cast(? as signed)`. It still finds rows by their index.
- MySQL can only stop a query from another connection. That one takes the place of the first, which is ended with all that it had
  open. By then, the number of the first could belong to somebody else if there are several servers at the same address. So this looks at
  the name that each server gives itself.
- MariaDB speaks the same protocol as MySQL, and a first query worked. But it does not say soon enough who waits for whom,
  so simulated runs with it need another way.
- The examples here compile today with a stand-in for `std/sql`, except for `sql"..."`, the two traits, and `?` where it has to
  pass on a type.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts. The [first step for
JSON](json.md#steps) comes before them.

1. *Done.* `sql"..."`, `sql.open` and `sql.memory` with their steps, `all`, `first`, `run`, `sql.Row`, and the effect `sql`,
   in simulated runs. *Test:* random queries give the same as the SQLite of
   Python. Every text arrives as it was, whatever is in it. The real file never changes, and each seed starts the same.
2. *Done.* Transactions. *Test:* random transfers between accounts keep their sum with every seed. If a task is stopped at any
   point, nothing is left half done. A program that forgets the transaction is found.
3. *Done.* Real runs, with threads and shared commits. *Test:* the same results as in simulated runs. The program is killed at random
   moments under load: everything that got an `Ok` is there afterwards, and nothing is there by half.
4. *Done.* `Env.get` with its effect `env`, and `sql.connect` for PostgreSQL. *Test:* random programs give the same with SQLite and
   PostgreSQL. Connections break after every byte, and `NoAnswer` and `NotSent` are always right.
5. *Done.* `sql.connect` for MySQL. *Test:* the same as for PostgreSQL, and a program that ends in the middle of any step is noticed.
6. *Done.* Simulated runs with both servers. *Test:* as in 2, and random programs give the same twice for each seed, also on
   a computer that is busy. Nothing is left behind on the server, and its other databases stay as they were.
7. *Done.* `--faults` for all three. *Test:* a program that gives up after `Again`, or repeats a payment after `NoAnswer`, is found.
   Four other mistakes of this kind are found too, and programs that do it right pass 1,000 seeds. What random transactions are told
   about their `commit` is always true.

From the first step on, the types, errors and `Sql` are made for all three, and the tests of step 1 already compare what each of
them would be sent.

Left for later: checking queries when compiling, bytes, streams of rows, transactions that only read, MariaDB, and a program
that ends at a random moment in a simulated run and starts again.
