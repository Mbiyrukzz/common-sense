# Several cores

*Status: implemented. All [steps](#steps) are done.*

Until version 0.5, a native program ran its tasks on one core, however many the computer has. Version 0.6 of the [roadmap](roadmap.md#06-more-systems-and-all-cores) begins with the
others. This document says what changes for programs, how it works, and in which order to build it. [Choices](#choices) gives the reasons.

## For whoever writes programs

There is no new word, and nothing to turn on. This program counts primes in 100 tasks, and uses all cores as it is:

```
fn count(from: Int, to: Int) -> Int {
    var found = 0
    for number in from..to { if is_prime(number) { found += 1 } }
    return found
}

fn main() {
    scope {
        var parts: List<Task<Int>> = []
        for i in 0..100 { parts.push(spawn count(i * 10_000, (i + 1) * 10_000)) }
        var sum = 0
        for found in parts.wait_all() { sum += found }
        print("${sum} primes")
    }
}
```

- **Tasks share nothing that changes.** That is so today, and it is why no new rules are needed: there is nothing that two of them could change at the same moment.
- **Only native programs do this.** `cns run`, `cns test` and `--seeds` still give one task after another its turn. So each run can be repeated, as before.
- **`--seeds` still finds what can happen.** Tasks only notice each other where they meet: at the start and end of a task, at a channel, a file or a database, and when they print. Between
  two such points, nobody can tell who was faster. So whatever happens on four cores is also an order in which they could have taken turns, and the seeds try those.
- **The order can differ from one run to the next.** If two tasks print, either can be first. With one core, a native program always has the order of `cns run`. If it relies on
  that, it has a mistake, which `--seeds` can find now, and which would then also show in real runs.
- **A single task does not get faster.** What takes long has to be divided into several.
- What `cancel()` and the end of a `scope` promise stays: after that, the tasks are gone, and so is all that they held.

A program that should have one core can get it from the system, as with `taskset -c 0 ./game` on Linux.

### C and raw memory

Few libraries in C expect that two cores call them at the same moment. And with [raw memory](language.md#raw-memory), two tasks can very well change the same place. So for these, everything stays as it is:

**All tasks that can get to C or raw memory take turns on one core.** The others run next to them on the rest. Nobody has to say which ones those are: the compiler knows from the
[effects](effects.md) of each function, and `cns effects` shows why. In a game, the first task calls SDL and draws, while others that only calculate have the other cores.

A [program without a system](language.md#programs-without-a-system) keeps one core. It would have to start the others by itself.

### What a service gains

This depends on what it does. I measured how long each thread of a native service works for a request:

| | The tasks | The thread for the network |
|---|---|---|
| Answers with a little JSON | 11 µs | 43 µs |
| Also calculates 100,000 rounds of a loop | 552 µs | 58 µs |

So with four real cores, I expect the second one to answer about three times as many requests. I expected that the first one gains nothing from this, as it spends its time in the network. What came of it is [below](#what-i-measured).

## How it works

**One queue for all cores.** Each core has a thread. It takes the next task from the queue, and goes on with it until that has to wait or its turn is over, as before. Tasks that can get to C have a second queue, from which
only the first thread takes any. `main` moves between the threads like all others, unless it can get to C, and goes back to the first one at the end. What decides about tasks, channels and
time is still the same code, behind a lock. So everything that tasks do with each other happens one after another, and only what they calculate happens at the same time.

**A thread only wakes another one if there is more to do than it can do itself,** and only one at a time. If there is still more when that one comes, it wakes the next. If a task sends something and then waits, the one that receives it goes on in the same thread. Without this rule, sending a number back and
forth took 3 times as long.

**While the first thread is in C, the others do the rest.** A call to C can take long, as when a game waits for the screen. So if a task has started another one or sent something, and then calls C, it wakes a thread
for that before. And if a task waits for a certain time, another thread looks at the clock.

**What goes to another task is marked.** A String, List or Map counts who has it. If two cores do so at the same moment, a count can be wrong, and then memory is freed too early. There are instructions that are safe, but
they are slow. So there are three kinds:

| | Counted | |
|---|---|---|
| It has never left its task | as today | nearly everything |
| It was sent, given to `spawn`, or is the result of a task | with the safe instructions | marked when it leaves, with all that is in it |
| It is in the source, as `"tea"` | not at all | it is never freed |

If only one task has a marked List again and wants to change it, it is not copied. It stays marked at first, and so does all that is put into it: a large Map that keeps the state of a program often goes
through a channel for each change, and looking at everything in it each time would be slow. After as many changes as it has elements, it counts as before again.

A program without tasks has nothing to mark, so it does not even look whether something is.

**The limit for memory** is divided. Each core takes a piece of what is left, and a new one when that is used up. So [R0010](language.md#stopping) can come earlier than with one core, by at most 1 MB for each. If
the limit is small or there are many cores, the pieces are smaller: all cores together never keep more than a quarter of the limit.

**Stopping a task that runs on another core** takes until the end of its turn, which is at most 1,000 steps, as it does not look before that. Whoever stops it waits that long. An error that stops the program does not wait: the first one is reported,
and nothing after it.

**Files and databases.** Several tasks can read files at the same moment. Whoever changes one is alone with that, so nobody sees half of what somebody else writes. Tasks that do something else go on meanwhile, which they could not before. Databases
have had threads of their own since they came. With SQLite, up to four queries read at once while another one changes something, as before. I had written here that it is one query at a time, which was wrong.

If `main` can get to C, only the first thread may run it. So that thread never waits for a file while others could: a task that is about to use one goes on in another thread. Otherwise a game would stand still while one of its tasks reads an image.

**What comes from outside rings a bell.** Requests, answers, results of queries and lines of the input come from threads of the library. They put what they have in a list and ring. If a thread of the program has nothing to do, it listens to the bell, and one is enough. If all are
busy, each looks at the end of its turn whether somebody has rung.

**The connections of a service have several threads,** half as many as there are cores, and at most 8. The first one accepts all connections and gives each to one of them, where it stays. A thread gets 64 before the next one gets any,
and after that, a new one goes to the thread that has the fewest. So a small service has one thread for them, as before. They share the limits: 10,000 connections and 256 MB of requests and responses. If there are too many connections, the one that was not used for the
longest time has to go, whichever thread has it. And Ctrl-C reaches the first thread, which tells the others. Once none of them reads another request, `serve` returns.

**If the time for a request is up,** its tasks are stopped, and they can be on any core just then. The thread that notices it waits until they are, answers with a 503, and frees what they had.

**If several tasks of a request fail at the same moment,** only the first error is reported, and all others end without a word. On one core, only one of them could get that far.

**Looking at something does not count.** If a function only reads an element of a List, or gets a String and only looks at it, the List or whoever called stays the owner. So there is nothing to count. That makes many programs faster. And
without it, several cores would be useless for data that they share: each look at a String would change its count, and only one core at a time can do that.

The compiler looks at each function and finds out where that holds. It still counts if a value is needed after its owner was changed or is gone:

```
let old = names[0]      // counted, as it is needed after the change
names[0] = "new"
print(old)
```

It also counts what is kept somewhere else, or sent. And a function that gives a List away needs its own. Otherwise the List would have two owners, and be copied when somebody changes it.

## What I measured

All of this is on a laptop with two cores, each of which can work on two things at once. So twice as fast is about what one can expect.

Counting, compared with today. The programs have one task, so this is only what it costs:

| | Safe instructions everywhere | Marked |
|---|---|---|
| Lists of structs with Strings, through many functions | 3.8 times as long | the same |
| Reading and writing JSON | 34% longer | 4% longer |
| Counting words | the same | the same |
| Multiplying matrices | 65% longer | the same |

Since then, the first step is built, and shows what it really costs:

| | More than before |
|---|---|
| Programs without tasks | none at all |
| A service that answers with a little JSON | 0.8 µs of 12, in the thread of the tasks |
| 200 tasks that change a Map with 5,000 entries, one after another, and 50 that look through the same 1,000 Strings | 58% more instructions, which take 2.2 times as long |

Nearly all of the last line came from the 50 tasks. I had not thought of that in the design. On its own, with 8 million looks at 1,000 Strings, it looks like this:

| | One core | All cores |
|---|---|---|
| Each look counts as before | 14 ms | would be wrong |
| Each look counts with the safe instructions | 113 ms | 87 ms |
| Looking does not count | 13 ms | 7 ms |

That is why the second step came in. With it, compared with the time before the first one:

| | Before | First step | Second step |
|---|---|---|---|
| The 200 tasks with the Map, and the 50 | 72 ms | 163 ms | 68 ms |
| Lists of structs with Strings, through many functions | 108 ms | 104 ms | 57 ms |
| Reading and writing JSON | 240 ms | 238 ms | 237 ms |
| A request to a service that answers with a little JSON, in the thread of the tasks | 12.0 µs | 12.9 µs | 12.2 µs |

In all examples together, 1,321 places in functions get a part of something, or a copy. 1,117 of them do not count any more. Of the rest, 89
are databases and channels, which always count. 35 are needed after a change. In the other 80, the compiler uses the same place for something else later.

The queue, in a small model in C with the same stacks:

| | One core | All cores |
|---|---|---|
| 16 tasks that calculate | 582 ms | 277 ms |
| 20,000 tasks of 50 µs | 1,169 ms | 531 ms |
| 100,000 tasks of 5 µs | 577 ms | 334 ms |
| 1,000,000 tasks that do nothing | 87 ms | 211 ms |
| A million numbers there and back, through channels | 85 ms | 132 ms |

So tasks that do next to nothing get slower, by about 0.1 µs each. It pays from a few microseconds of work on.

The third step shows what it is in real programs. "Before" is the version without threads, and "one core" is the new one with only one:

| | Before | One core | All cores |
|---|---|---|---|
| The primes from above, up to 2 million | 2,685 ms | 2,645 ms | 1,108 ms |
| 20,000 tasks of 65 µs | 1,328 ms | 1,340 ms | 687 ms |
| 50 tasks that look at the same Strings | 405 ms | 405 ms | 170 ms |
| 100,000 tasks of 7 µs | 714 ms | 727 ms | 604 ms |
| The 200 tasks with the Map, and the 50 that look through Strings | 83 ms | 93 ms | 101 ms |
| 400,000 tasks that do nothing | 175 ms | 190 ms | 425 ms |
| 500,000 numbers there and back, through channels | 105 ms | 124 ms | 193 ms |
| 2,000,000 numbers in one direction | 66 ms | 85 ms | 204 ms |

So with enough to calculate, the two cores do 2.4 times as much as one, as each can work on two things at once. With only one core, a task that calculates takes as long as before. Tiny steps cost more than in the model: a task that does nothing takes 1 µs from `spawn` to its result
instead of 0.5 µs, and a value through a channel 0.1 µs instead of 0.04 µs. That is the lock, and memory that goes from one core to the other. So it pays from about 10 µs of work on, and not from a few as I had thought.

Since then, the fourth step is built. This is how many requests the two services from [above](#what-a-service-gains) answer per second. Whoever asks runs on the same laptop, and needs a part of its two cores:

| | Before | All cores |
|---|---|---|
| Also calculates 100,000 rounds of a loop | 1,720 | 2,900 |
| Answers with a little JSON, one client | 6,600 | 6,700 |
| The same, three clients | 10,900 | 11,700 |

From the last line, I had concluded that one thread for the network takes 47 µs for each answer, and is enough up to about 20,000 answers per second. That was wrong. The program that asked, `ab`, took most of the computer for itself. With one that takes less,
the same service answers five times as many. The more there are at once, the less each of them costs the network, down to 11 µs. But then its thread is what limits such a service.

So the fifth step gave the network more than one thread. This is what one of these services answers per second, on two cores with one or two threads for the network:

| | One thread | Now |
|---|---|---|
| A little JSON, 1 connection | 20,400 | 20,000 |
| The same, 32 connections | 62,000 | 62,200 |
| The same, 128 connections | 63,800 | 84,300 |
| The same, 512 connections | 60,100 | 80,600 |
| Also calculates 100,000 rounds of a loop, 64 connections | 6,000 | 6,200 |
| The same, 256 connections | 5,500 | 5,300 |

So a service that only answers with a little JSON gains a third, once there are many connections. The differences in the other lines are chance, except for the last one, which may lose up to 4%: there, the second thread takes some time from the tasks, and has little to do.

## Choices

**One queue, and not one for each core.** With their own, cores have to take tasks from each other when they run out, and it is much harder to say that nothing is lost. The numbers above
show that one is enough for four. With many more cores, it may not be. That can be changed later without anybody noticing.

**The VM keeps one core.** It is there to try things out and to find mistakes, and for that, a run has to be repeatable. And it is written without `unsafe`, so all of its counts would have to be the slow kind.
Whoever wants speed gets more from `--native` than from any number of cores.

**Nothing to turn on.** An option would mean that nobody has it on, or that programs depend on it. As the rules of the language already allow any order, no correct program can tell.

**Marking, and not copying.** In Erlang, each message is copied. Then tasks share nothing at all, but sending a List with a million elements takes milliseconds each time. Marking also has to look at each of them, but
only once.

**C stays on one core, without a way to change that.** Some libraries do allow several. But a mistake there cannot be found with `--seeds`, as C does not run in the VM. If somebody needs it,
it could be a word in the declaration, next to `extern`.

## How to trust it

This is the most dangerous change so far. A mistake here shows once in a million runs, and then somewhere else. So:

- With one core, everything has to do the same as before. All tests of native programs run like that too.
- GCC can watch each access to memory and report if two cores use the same place without a lock (`-fsanitize=thread`). Random programs with tasks and channels run like that.
- The programs that count each object run with all cores, and nothing may be left at the end.
- Tests stop tasks at any moment while they run on another core.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. **Counting that several cores can share.** Everything still runs on one. *Done.* *Test:* all native programs do the same as before. Those without tasks are as fast as before. In tests, they look whether all that another task gets is marked. I planted 15 mistakes in how it counts, and the tests notice all of them.
2. **Looking without counting.** This was not in the first version of this document, see [What I measured](#what-i-measured). *Done.* *Test:* random programs do the same as in the VM, and nothing is used after it was freed. The 50 tasks above are as fast as before the first step. I planted 27 mistakes in the compiler. The tests notice 23. The other four do no harm: with two of them, programs only count more often, and with the other two, no program can go wrong.
3. **Tasks and channels on all cores,** and C and raw memory on one of them. *Done,* for programs that use no HTTP, databases, files or input. Those kept one core until the next step. *Test:* what is under [How to trust it](#how-to-trust-it). The primes above take at most 60% of the time on this laptop, and now it is 41%.
   I planted 49 mistakes. The tests notice 47, and the other two do no harm. Five were missed at first, and led to four more tests. One of these found a mistake of mine: while the first thread was in C for long, a task that slept could
   oversleep.
4. **HTTP, databases, files and the input.** *Done.* *Test:* the tests of the server, the client and all databases pass with all cores. An error in a request still ends only that one.
   I planted 31 mistakes. The tests notice 26. Four of the others skip something that happens a second time anyway, and one only makes programs slower. Nine were missed at first, and led to three more tests and to larger ones. These found two mistakes of mine. If several
   tasks of a request failed at the same moment, each error was reported. And a report could look for the tasks that had started the one with the error when another core had just stopped and freed them. A third one was in the plan: a task that waited for a slow file could keep the first thread
   from `main`.
5. **The network in several threads.** *Done.* *Test:* a service that only answers with a little JSON answers more requests than before, see [What I measured](#what-i-measured). And the tests of the server pass once with each connection in another thread than the one before.
   I planted 23 mistakes. The tests notice 20. Two of the others only make programs a little slower. With the third, one connection too many is counted if a service ends at the moment when it gets one. Three were missed at first, and led to better tests.

## Not known yet

- Whether it matters that a place in a function still counts because it is used for something else later. The compiler could divide it. That only pays if several cores look at the same thing there.
- Whether tasks of a few microseconds matter to anybody. If so, a thread could take several of them out of the queue at once.
- How it does with 8 or more cores. I can only try four, of which two are real.
- How fast it is on ARM. Its cores see what others write in another order, which an emulator does not always show.
