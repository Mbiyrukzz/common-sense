# Tasks

*Status: approved. The [steps](#steps) say what is implemented.*

A task is a call that runs alongside others. This document says how tasks look, what
they may do, and in which order to build them. [Choices](#choices) gives the reasons, and says where this
differs from earlier plans.

## Example

```
fn load_page(id: Int) -> Result<Page, Problem> {
    scope {
        let user = spawn load_user(id)
        let orders = spawn load_orders(id)
        return Ok(Page { user: user.wait()?, orders: orders.wait()? })
    }
}
```

Both functions run at the same time. If there is no such user, `?` leaves the scope, and
the orders are no longer loaded. `load_user` is a normal function: nothing in it says that it
is used in a task.

## Starting

`spawn` stands before a call of a function or method, inside a `scope` in the same function. The task
belongs to the innermost scope.

The arguments are evaluated first, in the function that starts the task. What the task gets
follows from the parameters, as in any other call:

| Parameter | The task |
|---|---|
| `user: User` | reads the value as it was when the task started |
| `user: take User` | owns it, and the variable is gone |
| `user: mut User` | an error: two tasks could change the same variable |

The first is the rule that loops have for lists. It costs a copy only if one side
changes the value while the other still has it.

So no two tasks can ever change the same value, and there are no data races. What can still
vary is the order in which tasks print, and send and receive messages.

## Waiting

`spawn load_user(id)` gives a `Task<Result<User, Problem>>`.

| Method | Does |
|---|---|
| `wait()` | pauses until the task is done, and gives its result |
| `wait_at_most(duration)` | the same as an Option; when time is up, cancels the task and gives `None` |
| `cancel()` | stops the task |

- All three take the Task, so waiting twice, or for a cancelled task, is an error when compiling.
- A function without a result gives a `Task` without a type. Its `wait()` gives nothing, and
  its `wait_at_most` a Bool: whether it finished.
- A Task that gives a Result cannot be ignored. It has to be used, or started with `let _ = spawn save()`.
- A Task stays in its scope. It cannot be returned from there, stored in a variable from outside, given to
  another task, or sent to one.

`sleep(duration)` pauses the task that calls it.

## Leaving a scope

- At the closing `}`, the scope waits for all its tasks.
- `return`, `?`, `break` and `continue` cancel the tasks that are left. Whoever leaves early does not
  need them.

Either way, no task is left when the scope is. A function that has returned has nothing running
in the background.

An `Err` is a value like any other, and does nothing until someone waits for it. So which of two
errors is returned depends on the order in the program, and not on which came first.

## Cancelling

A cancelled task stops where it is, together with all tasks it started. Its values are freed. It cannot
prevent or notice this, and nobody can be waiting for its result. This is safe, because no
other task could see its values half changed.

It is not safe for the world outside. A payment that was sent stays sent, also if the task never
saw the answer. What must not be cut off halfway has to be waited for before leaving the scope.

## Deadlines

A deadline is for a call:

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

`load_page` and everything it started ends after two seconds. None of these functions has to be
given the deadline or check it.

## The same for many

```
fn load_users(ids: List<Int>) -> Result<List<User>, Problem> {
    scope limit 10 {
        var users: List<Task<Result<User, Problem>>> = []
        for id in ids { users.push(spawn load_user(id)) }
        return users.wait_all_ok()
    }
}
```

With `limit 10`, `spawn` itself waits while ten tasks of the scope are running. A long list then cannot flood
a database, or fill the memory with tasks.

| Method of a List of tasks | Gives |
|---|---|
| `wait_all()` | a List with all results, in the order of the tasks |
| `wait_all_ok()` | `Ok` with all values, or the first `Err` in the order of the tasks |

## Channels

A channel hands values from one task to another.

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

| Method | Does |
|---|---|
| `Channel.new(size)` | makes a channel with room for `size` values, at least 1 |
| `send(value)` | gives the value away; waits while the channel is full |
| `receive()` | `Some(value)`; waits while the channel is empty; `None` once it is closed and empty |
| `close()` | says that nothing more will be sent |

- `for value in channel` receives until the channel is closed. Each value goes to one task, which
  owns it.
- A Channel is the one thing that tasks share. It is not moved, and all copies are the same channel.
- Every channel has a size. A producer that is too fast then waits, instead of filling the memory.
- Sending after `close` stops the program, and so does `close` while a task waits to send. The side that sends should
  be the one that closes.
- A channel cannot carry values that contain channels of its own type. Otherwise values could
  contain themselves, and counting references would not free them.

To wait for several things at once, let them all send to one channel, with an enum for what can
happen. This is also how tasks work on the same data: one of them owns it, and the others ask.

```
enum Request {
    Add(String, Int)
    Count(String, Channel<Int>)
}

fn keep_stock(requests: Channel<Request>) {
    var stock: Map<String, Int> = [:]
    for request in requests {
        match request {
            Add(item, count) => {
                let before = match stock.get(item) { Some(n) => n, None => 0 }
                stock[item] = before + count
            }
            Count(item, answer) => match stock.get(item) {
                Some(n) => answer.send(n)
                None => answer.send(0)
            }
        }
    }
}
```

## Stopping

An error that stops the program does so in any task. The trace goes on where the task was
started, as that function is always still there:

```
[R0002] Stopped: division by zero
  in average (page.cns:4:20)
  in a task from load_page (page.cns:12:22)
  in main (page.cns:20:5)
```

| Code | Cause |
|---|---|
| R0017 | Every task is waiting, and nothing can wake one. Shows where each of them waits |
| R0018 | `send` on a closed channel |
| R0019 | More tasks than allowed: 100,000, or what `--tasks` says |
| R0020 | A size or limit below 1 |

R0017 finds only programs that are stuck as a whole. If two tasks wait for each other while a third goes
on, nothing is reported.

## Repeating a run

Tasks take turns. A turn ends when a task waits, or after a fixed number of calls and loop iterations, so
one that calculates for long does not hold up the others.

| Command | Order of turns | Clock |
|---|---|---|
| `cns run` | first come, first served | real |
| `cns run --now <time>` | first come, first served | simulated, starts at this time |
| `cns run --seed 42` | chosen by the seed, as is the length of turns | simulated |
| `cns run --seeds 1000` | tries the seeds 1 to 1000, and names the first that stops the program | simulated |

The simulated clock stands still while any task can run. When all are waiting it jumps to
the moment at which the next one wakes up. A test with an hour of `sleep` is over at once,
and the same seed always gives the same run. The price is that calculating takes no time, so
such a run does not show that something is too slow.

For `--seeds` to find more than crashes, a program needs a way to say what must be true. That
would be `assert(condition)`, which stops it if the condition is false.

Later, the network and databases have to go through the same `Host` as the clock. Then failures
of those can be simulated and repeated too.

## Choices

**One thread for each run, at first.** The original plan was to spread tasks over all cores. That needs
reference counts that are safe between threads. I tried it: programs with strings and JSON take
8 to 12% longer, those with calls and lists 3 to 6%. It would also make a run impossible to repeat. A backend mostly
waits, which one thread can do for many tasks. With HTTP, several VMs can share
the requests, one for each core. A single request that calculates a lot will not get faster by that. No rule in
this document promises one thread, so programs would not have to change.

**`spawn` takes a call, not a block.** In a block, it would be unclear whether `return` and `?` leave the
task or the function, and which variables are copied or moved. A call has answers to all of that, and
its name shows up in traces. The price is a function for each kind of task.

**A deadline is for a call, not a block.** The earlier idea was `within 2s { ... }`. A block that is cut off
anywhere leaves its function with variables that are half changed or moved away. A task
has only its own.

**Leaving early cancels, reaching the end waits.** That needs no policy to be chosen for
each scope, and the common cases are right.

**`scope` is written out.** Every function could be a scope by itself, but then it would
wait at its end without anything there showing it.

**An error that stops the program is not caught, for now.** It is a bug, and there is nothing yet that
could go on without the task. A server needs this: one bad request must not end the
others. As tasks share nothing, it can be added with HTTP without changing the rules here.

**`actor` instead of `Shared<T>`, later.** `keep_stock` above works, but it is long for a counter
or a cache. An actor would be a struct that tasks can share, whose methods run one at a time:

```
actor Counter {
    count: Int
    fn add(mut self) { self.count += 1 }
}
```

Calls look like all others, and there is nothing to lock. It would replace both `Shared<T>`
and the `receive` blocks of the original plan. It gets a design of its own once channels work.

## In the VM

- Each task has its own registers and list of calls. The VM works on those of the current task and swaps them at
  the end of a turn, so programs without tasks should run as fast as now.
- The end of a turn uses the check that `--budget` has at calls and backward jumps, so it adds none.
- `--budget`, `--memory` and the limit on registers count for all tasks together.
- `Task` and `Channel` are objects, with an entry in the list of collection types for what they carry.
- The verifier checks that a call of `Spawn` fits the function, and that every path through a function closes
  the scopes it opened. Ownership of tasks is checked by the compiler. Bytecode that breaks
  those rules can wait forever, but not harm the VM.
- `Host` gets a way to wait until a time. The simulated clock is one that moves instead.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. *Done.* `scope`, `spawn` and `wait`, turns, `--seed`, and the report for programs that are stuck.
   *Test:* programs that only spawn and wait give the same results for every seed. No
   existing program gets slower.
2. *Done.* `sleep`, `cancel`, `wait_at_most`, and the simulated clock. *Test:* cancelling at every possible turn
   leaves no memory or task behind.
3. *Done.* Channels. *Test:* random programs with several senders and receivers lose and repeat no value.
4. `scope limit`, `wait_all`, `wait_all_ok`, `assert` and `--seeds`. *Test:* a program with a planted
   mistake in its order is found, and its seed repeats it. 100,000 tasks at once stay within the default memory.
   Tasks that change places at every use of a channel are rare for now, about one seed in a thousand for two tasks that
   send twice. `--seeds` should try such orders more often.

Left for later: actors, containing errors in one task, several VMs, `receive` with a deadline, and tasks that can be
saved and continued after a crash.
