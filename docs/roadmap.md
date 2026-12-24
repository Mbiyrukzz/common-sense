# Goals and roadmap

*Status: proposed. The [open questions](#open-questions) are at the end.*

## What this is for

Common Sense is a language for backends: services that answer requests, keep data, and talk to other services. Their worst
mistakes rarely show while programming. Two requests come at the same moment, an answer gets lost, or a package does something
that nobody expected. **Common Sense finds such mistakes before others do, and can repeat each of them.**

It is for small teams who run a few services and have nobody who only looks after them.

## Goals

Each has a way to tell whether it is reached.

| Goal | Reached when | Today |
|---|---|---|
| **Mistakes show before they do harm** | For each kind in the [list](#mistakes-to-find), there is a program with it, and `cns run --seeds 1000 --faults` finds it in 10 seconds | 5 of 8 kinds |
| **A package does only what it may** | No package can use files, the network, a database or the environment without `allow` | files and the network |
| **A service needs nothing else** | A shop with accounts, orders and payments is written without anything but `cns` and a database | no database yet |
| **It can be learned in an afternoon** | Four of five people who know another language build the service of the tutorial in 3 hours, without help | nobody has tried |
| **The tools never make you wait** | `cns check` takes less than a second for 50,000 lines, and a program starts in less than 10 ms | 0.4 s, and 1.2 ms |
| **It is fast enough to forget about** | 10,000 requests per second with a query each, on a laptop | 38,000 without one |
| **It can be trusted** | A security review by others finds nothing that lets a request harm the service. No crash of the VM for 6 months of real use | not started |

### Mistakes to find

| Mistake | Found today |
|---|---|
| Two tasks change the same thing at the wrong moment | yes |
| Tasks wait for each other forever | yes |
| A request is sent twice after a lost answer | yes |
| Something counts as done, although nobody has seen it | yes |
| Two tasks undo each other's changes to a file | yes |
| Half of a change stays in the database | with [transactions](databases.md#transactions) |
| Two transactions overwrite each other | with [transactions](databases.md#transactions) |
| The program ends in the middle, and starts again with what is there | planned for [0.4](#04-a-real-service-relies-on-it) |

### What it is not for

- Programs for browsers, phones or desktops, and systems without an operating system.
- Calculations with large tables of numbers. There are better languages for that.
- Being the fastest. If a program has to be easier to understand or faster, the first counts.
- Many ways to do the same thing. A feature needs a mistake that it prevents, or a program that is too hard without it.

## Roadmap

Each version is done when its last line is true, and not on a certain day. Everything larger gets a design first, as before.

### 0.2: a service that keeps its data

1. [JSON from structs and back](json.md).
2. [Databases with SQLite](databases.md): steps 1 to 4.
3. `Env.get`, for settings and passwords, with the effect `env`.

*Done when* `examples/stock` keeps its stock and orders in a database, and can be killed at any moment without losing an order.

### 0.3: others can try it

This is the first launch, as a preview that says so.

1. Everything around the language: a licence, `cns` to download for Linux and macOS, and tests that run by themselves for each change.
2. For each day: `cns new`, `cns test`, which finds the tests and runs them with many seeds, and `cns fmt`.
3. An extension for VS Code, with colours and the errors of `cns check` while typing.
4. Queries are checked against the tables when compiling.
5. Two or three programs of several hundred lines, to find what is missing or annoying in the language. What they need most is
   built before the launch, and the rest is written down.
6. A tutorial that builds one service from nothing, with a mistake that `--seeds` finds.

*Done when* four of five people get through the tutorial in 3 hours without help.

### 0.4: a real service relies on it

1. [PostgreSQL](databases.md#postgresql): steps 5 and 6.
2. What running a service needs: logs with levels and times, numbers for monitoring, and a type for bytes.
3. The program ends at random moments in simulated runs, and starts again.
4. Packages that can be downloaded, with fixed versions and their effects visible before.
5. Whatever the people who tried 0.3 needed most.

*Done when* a service of our own has run for 3 months, and there is a simulated run for each mistake that it had.

### 1.0: others can rely on it

1. A promise: programs for 1.0 compile and do the same with every 1.x.
2. A security review by somebody from outside, and all that it finds is repaired.
3. A way to report security problems, and to hear about them.

*Done when* three services by other people have run for 6 months.

### Later, if measurements or users ask for it

A JIT with Cranelift, several VMs to use all cores, [actors](tasks.md#choices), streams and WebSockets, MySQL and MariaDB,
OpenAPI, Windows.

## Why in this order

**Data before tools.** Without a database, a tutorial could only build toys, and what people say about those does not help much.

**SQLite before the launch, PostgreSQL after it.** A preview shows whether people like the language and what simulated runs do.
SQLite is enough for that, and needs no server to try it. PostgreSQL is a large part of the work on databases.

**A real service of our own before 1.0.** Tests only find what somebody thought of.

**No JIT for now.** Services mostly wait. For each request with JSON, the VM works for some microseconds, while a commit to the
disk takes milliseconds.

**No dates.** How long 0.2 and 0.3 take depends on work. For 0.4 and 1.0, it depends on months of real use that nobody can
speed up.

## Open questions

These need a decision by the owner of the project.

| Question | By | Suggestion |
|---|---|---|
| Is 0.3 the launch, or 0.4? | now | 0.3, called a preview |
| May PostgreSQL wait until after the launch? | now | yes |
| Which licence? | 0.3 | Apache 2.0 or MIT. Both are common, and let companies use it |
| Is the name free? "Common sense" is hard to find in a search, and may belong to somebody as a brand | 0.3 | look into it before anything is public |
| Which service of our own runs on it first? | 0.4 | a small one that would not hurt if it stops |
| Who does the security review, and who pays for it? | 1.0 | |
