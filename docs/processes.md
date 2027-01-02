# Tasks in a process of their own

*Status: proposed on 2027-01-02, and not approved yet. Nothing of it is built. The [steps](#steps) say what comes when.*

Some code reads what strangers have sent: a picture, a mail, a page of a browser. If there is a mistake in `cns`, in the C compiler or in a library in C, such a file can take over the whole program, with all its passwords and files. This document puts
such code into a process that the system has locked in. Whoever takes it over has nothing but that code.

It is one word, `locked`, and needs [`contained`](connections.md#contained-errors) first. [Choices](#choices) gives the reasons.

## Example

```
// Reads a picture that a stranger has sent.
fn decode(file: Bytes) -> Result<Picture, String> { ... }

fn preview(file: Bytes) -> Result<Picture, String> {
    scope {
        let task = spawn locked decode(file)
        return match task.wait_at_most(Duration.seconds(5)) {
            Some(result) => match result {
                Ok(picture) => picture
                Err(stopped) => Err("the picture is broken: ${stopped.why}")
            }
            None => Err("this takes too long")
        }
    }
}
```

It is the same as `spawn contained`, with the same type: a `Task<Result<Result<Picture, String>, Stopped>>`. Waiting, time limits, `cancel()` and the end of the `scope` work as for every task. What is different:

- **It has no way to the world.** The compiler reports any [effect](effects.md) that `decode` has, with the way there, as it does for a package without `allow`. And the system refuses files, connections and other programs, also if somebody has taken over the process.
- **It cannot see the memory of the program.** It starts empty, and only gets its arguments. Environment variables are not there either, as they can contain passwords.
- **A crash ends only this task.** That holds for mistakes in C and with raw memory too, which `contained` cannot catch. They are a `Stopped` with the code R0044.

## Both sides can talk

A [channel](language.md#channels) as an argument works across the border. So a task can live for long, and get orders:

```
fn page(orders: Channel<Order>, news: Channel<News>) { ... }

fn tab(html: Bytes) {
    let orders: Channel<Order> = Channel.new(16)
    let news: Channel<News> = Channel.new(16)
    scope {
        let task = spawn locked page(orders, news)
        orders.send(Order.Show(html))
        for what in news {
            match what {
                Title(text) => print("title: ${text}")
                Open(address) => print("the page wants to open ${address}")
            }
        }
        ...
    }
}
```

If the page needs something from the network, it says so in `news`, and the program decides. That is the whole idea: all that leaves the process goes through a `match` that somebody has written.

- If the process ends, its side of each channel is gone. Whoever waits there gets `None`, as if the channel was closed. Sending to it does nothing, and does not stop the program with R0018: nobody can know in advance that a process crashes. `task.wait()` says why.
- Everything can be sent that belongs to nobody else: numbers, Strings, Bytes, Lists, Maps, structs and enums. Tasks, connections, databases, transactions, Pointers, and channels inside of other values are an error of the compiler.

## What the system refuses

| | How | |
|---|---|---|
| Linux, Android as a program | seccomp: a list of 35 calls that may be used, for memory, threads, the clock, and the connection to the program | [tried](#what-i-tried) |
| Windows | AppContainer, and a job that allows no other program | not tried |
| macOS | its sandbox has no official interface for programs like ours | not tried |
| Apps for Android | needs a service in Java that is marked as isolated | not tried |
| Browsers, and programs without a system | there are no processes | never |

**Where a task cannot be locked in, `spawn locked` is an error when building.** It never runs without the lock. If the system refuses at run time, such as an old Linux, the task ends at once with a `Stopped`.

## Limits

- Each process may use as much memory as [`--memory`](language.md#native-programs) says, and has its own count.
- The time limit is that of the task, as above. A process that does not end by itself is ended by the system.
- At most 100 at the same time. More have to wait, as with `scope limit`.
- C can be used in it, as an effect that is allowed: `spawn locked(raw) decode(file)`. That is for decoders in C, which need the lock most. Their calls to the system are refused like all others.

## Simulated runs

In `cns run` and `cns test`, it is a contained task in the same process, so nothing has to start and every seed can be repeated. All that it gets and sends is turned into bytes and back, as for real. With `--faults`, the process dies at any moment, in one of twenty. This finds
programs that wait for an answer that never comes.

`cns run` does not lock anything. `cns` says so once, if the program uses `locked`.

## What it does not do

- **It is no protection against mistakes in the kernel or in the processor.** Browsers by large companies have several layers, and still get broken now and then.
- **It does not make an answer true.** Who has taken over `decode` can give back any picture. So what comes out of it is from a stranger as well.
- No permission for a single file or address. Whoever needs that lets the program open it, and sends the Bytes.
- No starting of other programs. That is an effect of its own, and another document.

## What I tried

On a laptop that was busy with other things, with a native program of today and 60 lines of C:

- **Programs by `cns` work while they are locked in.** With a list of 35 calls, 200 tasks calculated on all cores, used Lists and printed. `File.read`, `File.write` and `http.get` gave their usual errors, such as `the system does not allow this`. So the library needs no change for them.
- **A crash stays there.** I let the process write to an address that does not exist. The program got that it had ended with signal 11, and went on.

| | The fastest of 8 to 11 runs |
|---|---|
| From the start of the process to its first answer | 2.7 ms |
| 100 bytes, and an answer | 13 µs |
| 1 MiB, and an answer | 0.24 ms |

The slowest took 8 ms, 142 µs and 1.2 ms. So it is fine for a picture or a page, and too slow for each line of a file.

**The examples.** With plain `spawn` instead of `spawn locked`, and a function that gives the same type, both run with today's compiler, with 200 seeds.

## Choices

**A word next to `spawn`, and not a library for processes.** A task already has all that is needed: it shares nothing that changes, somebody waits for it, and it ends with its scope. With processes as in other languages, each program would have to invent its own messages, and forget what happens if one
side dies.

**`locked`, and not only a process.** A process without a lock would be useful too, but everybody would think that it is safe.

**No effects at all, instead of a list.** With a list, the first program that needs one file would allow all of them. Sending Bytes is a little more work, and keeps the decision where it can be seen. C is the exception, as there is no other way to use a decoder by others.

**It starts again from the beginning, and is no copy of the program.** On Linux, `fork` would be quicker. But then the process has everything that is in the memory, and that is what it must not have. It also works badly with threads, and Windows does not have it.

**What comes back is checked as if a stranger had sent it.** A Bool that is neither true nor false, a String that is no UTF-8, or a variant that does not exist would harm the memory of a native program. So each value is looked at when it arrives. If one is wrong, the process is ended, and the task
gives a `Stopped`.

**The border is the same in the VM.** Otherwise, a test could pass with a value that does not get across.

## In the compiler and the runtime

- The compiler gives each function after `spawn locked` a number. The process is the same program, which starts with this number instead of `main`, before anything else has happened.
- Values get a form in bytes by their type, as with `to_json`, but without names. `Layout` and JSON already have most of that.
- The connection is a pair of sockets on Linux, and pipes on Windows. The threads that look after requests look after these too.
- The lock comes after the threads of the runtime have started, and before the first argument is read. On Linux, it holds for all threads.
- Of what was open, the process gets nothing but this connection, and its errors on stderr.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts. They come after [`contained`](connections.md#steps), which is step 1 there.

1. `spawn locked` in the VM, with the check for effects and values that go through bytes. *Test:* random values of all types arrive as they were. Broken bytes never get through: each one is either a value or a `Stopped`.
2. Native programs on Linux, for Intel and ARM. *Test:* C that tries every call of the system in the process, and only those on the list work. The process is killed at random moments, and nothing is left of it. It sees no variable and no open file of the program.
3. Channels. *Test:* the random programs with tasks do the same with some of them locked in.
4. `--faults`.
5. Windows. *Test:* the same as for step 2. If AppContainer does not do what it should, this stays an error there.

## Not known yet

- Whether the runtime can do without any of the 35 calls. Each one fewer is better.
- Whether the lock on Windows lets threads and memory work as usual.
- Whether somebody needs a process that stays ready, for those 3 ms.
