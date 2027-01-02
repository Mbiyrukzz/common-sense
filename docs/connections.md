# Connections

*Status: approved on 2027-01-01. Nothing of it is built yet. The [steps](#steps) say what comes when.*

Today, a program can only speak HTTP. Mail, chat, a game with several players, or a printer need a connection on which both sides say what they want, when they want.
This document is about three things that belong together:

- **Connections:** listening for them, calling others, reading and writing.
- **TLS** on them, from the start or in the middle, for both sides.
- **Contained errors:** a mistake in one task ends this task, and not the program. Without that, one strange message could end the connections of everybody else.

It is version 0.8 of the [roadmap](roadmap.md#08-services-that-speak-their-own-protocol). [Choices](#choices) gives the reasons.

## Example

```
import std/net

struct Shop: net.Service {
    stock: Map<String, Int>

    fn talk(self, connection: take net.Connection) {
        let _ = self.answer_all(connection)
    }

    fn answer_all(self, connection: net.Connection) -> Result<Int, net.Error> {
        while true {
            let line = connection.read_until("\r\n".to_bytes(), 1_000)?
            let item = match line.to_text() { Some(text) => text, None => "" }
            let count = match self.stock.get(item) { Some(count) => count, None => 0 }
            connection.write("${count}\r\n".to_bytes())?
        }
        return Ok(0)
    }
}

fn main() {
    match net.serve(7000, Shop { stock: ["tea": 10] }) {
        Ok(count) => print("talked to ${count} clients")
        Err(message) => print("cannot start: ${message}")
    }
}
```

```
$ printf 'tea\r\n' | nc localhost 7000
10
```

`answer_all` ends with the first error. Mostly this is `Ended`, as the client has nothing more to say.

## Services

A service is a type with the trait `net.Service`. Its method `talk` gets a connection, and has it until it is done. The rest is as with [HTTP](http.md#services): `net.serve(port, service)` gives each connection
a task of its own, `self` cannot change, and only programs on the same computer can reach the service unless the settings say otherwise.

`net.serve_with(settings, service)` is for everything that `net.serve` decides itself:

| Field | Default | Says |
|---|---|---|
| `port` | | where to listen |
| `host` | `"127.0.0.1"` | who can reach the service. `"0.0.0.0"` is everybody |
| `max_connections` | 1,000 | how many there can be at the same time. More have to wait |
| `at_most` | 30 seconds | how long a call that reads or writes can take, see [below](#time) |
| `certificates` | `None` | with [some](#certificates), each connection starts with TLS |

- A program can have several services, each in a task: `spawn net.serve_with(mail, ...)`, and `http.serve` next to it.
- An error in `talk` ends only this connection. The reason goes to stderr, as for a request, with `While talking to 203.0.113.7. The server goes on`.
- For a port below 1024, the system has to allow it. With systemd, this is `AmbientCapabilities=CAP_NET_BIND_SERVICE`.

### When the program has to stop

After Ctrl-C or `SIGTERM`, no new connections are accepted. Everybody who reads gets the error `Stopping`, also if they are already waiting. Writing still works, so a service can say goodbye in the way of
its protocol. After 5 seconds, the connections that are left are closed, and their tasks stopped. Then `net.serve` gives `Ok` with how many there were.

## Reading and writing

| Method | Gives |
|---|---|
| `read(max)` | what has come, as soon as there is at least one byte, and not more than `max` |
| `read_until(end, max)` | everything before `end`, which is taken away too |
| `read_exactly(count)` | that many bytes |
| `write(bytes)` | how many bytes that were, once the system has room for the rest of them |
| `address()` | the address of the other side, such as `203.0.113.7` |
| `close()` | nothing. What was written still goes out |

- All that come or go are [Bytes](language.md#bytes), as nobody knows whether they are a text.
- **What one side writes at once can arrive in pieces,** and two things that were written apart can arrive as one. So `read` is only for bytes that are passed on, such as a large file. All others say where
  something ends.
- Everything that reads has a limit, so nobody can fill the memory by never ending a line.
- If the program does not read, the other side has to wait at some point. At most 64 KiB are kept for it.
- **A connection has one owner,** like a [transaction](language.md#transactions). It cannot be copied. A function that only uses it has a parameter `connection: net.Connection`, and one that keeps it, or a task, has to `take` it.
  When nobody has it any more, it is closed.

### Errors

All of these, and [`net.connect`](#calling-others), give a Result with a `net.Error`, which has a text form:

```
enum Error {
    NotConnected(String)    // there is no connection
    NotTrusted(String)      // the certificate of the other side is wrong
    Ended                   // the other side has said all that it wanted to
    Broken(String)          // the connection broke, or ended in the middle of something
    TooLong                 // `end` is not in the first `max` bytes
    TooSlow                 // the time is up
    Stopping                // the program has to stop
}
```

- After `TooLong`, `TooSlow` and `Stopping` when reading, nothing is lost: what has come is still there for the next call.
- After an error when writing, a part may be out. So each further `write` gives the same error.
- **An `Ok` from `write` does not say that anything has arrived.** Only an answer does. If a connection breaks after an order and before the answer, nobody knows whether it was carried out. This is the same as `NoAnswer` in
  [HTTP](http.md#sending-requests), and the program has to be able to say so:

```
enum Sent {
    Yes
    No(String)
    Unknown(String)    // it can be there or not
}

// The last step of giving a mail to another server.
fn hand_over(server: net.Connection, message: Bytes) -> Sent {
    return match ask(server, message + "\r\n.\r\n".to_bytes()) {
        Ok(answer) => if answer.starts_with("250".to_bytes()) { Sent.Yes } else { Sent.No("it was refused") }
        Err(error) => Sent.Unknown("${error}")
    }
}

fn ask(server: net.Connection, bytes: Bytes) -> Result<Bytes, net.Error> {
    server.write(bytes)?
    return server.read_until("\r\n".to_bytes(), 1_000)
}
```

### Time

Each connection has a field `at_most`. It is for a whole call, and not for each byte: whoever sends one letter a minute does not keep a line open. A program changes it when a step needs longer:

```
var server = net.connect("mail.example", 25, Duration.seconds(30))?
server.at_most = Duration.minutes(10)
```

### Two tasks for one connection

Sometimes both sides talk whenever they like. A mail program waits for new mail, for example, and can say something itself at any moment. Then one task reads, and another one writes:

```
enum News {
    Line(Bytes)
    Changed(Int)
    Gone
}

fn talk_both_ways(connection: take net.Connection, news: Channel<News>) {
    let halves = connection.split()
    scope {
        spawn read_all(halves.reader, news)
        let _ = tell(halves.writer, news)
    }
}

fn read_all(reader: take net.Reader, news: Channel<News>) {
    while true {
        match reader.read_until("\r\n".to_bytes(), 1_000) {
            Ok(line) => news.send(News.Line(line))
            Err(_) => break
        }
    }
    news.send(News.Gone)
}

fn tell(writer: net.Writer, news: Channel<News>) -> Result<Int, net.Error> {
    for what in news {
        match what {
            Line(line) => {
                writer.write("OK ".to_bytes() + line + "\r\n".to_bytes())?
            }
            Changed(count) => {
                writer.write("* ${count} EXISTS\r\n".to_bytes())?
            }
            Gone => break
        }
    }
    return Ok(0)
}
```

Whoever else has `news` can tell this client something, without knowing that there is a connection. `split` takes the connection and gives a struct with both halves. Each has one owner, and its own `at_most`. The
connection is closed when both are gone.

## Calling others

`net.connect(host, port, at_most)` gives a `Result<net.Connection, net.Error>`. The Duration is for finding the address and connecting, and is the `at_most` of the connection at first. If a name has several addresses, they are tried as
for [HTTP](http.md#in-the-compiler-and-the-vm).

## TLS

Some protocols start with TLS, and some begin without it until one side asks for it. A connection can do both:

| Method | For |
|---|---|
| `accept_tls(certificates)` | the side that has the certificate |
| `start_tls(name)` | the other one. The certificate has to be for this name, and from somebody whom the system trusts |
| `start_tls_unchecked(name)` | the same with any certificate. Nobody can read along, but it can be anybody |
| `security()` | `Open`, `Encrypted`, or `Checked` after `start_tls` |

The first three **take the connection and give a new one.** So the old one cannot be used by mistake, and there is no moment at which two tasks disagree about it. This is how a mail server does it:

```
enum Security { Open, Encrypted, Checked }    // in `std/net`

fn session(first: take net.Connection, certificates: net.Certificates) -> Result<Int, net.Error> {
    var connection = first
    say(connection, "220 mail.example")?
    while true {
        let line = connection.read_until("\r\n".to_bytes(), 1_000)?
        if line == "STARTTLS".to_bytes() {
            say(connection, "220 go ahead")?
            connection = connection.accept_tls(certificates)?
        } else if line == "QUIT".to_bytes() {
            say(connection, "221 bye")?
            return Ok(0)
        } else {
            match connection.security() {
                Open => say(connection, "530 only with TLS")?
                _ => say(connection, "250 ok")?
            }
        }
    }
    return Ok(0)
}

fn say(connection: net.Connection, line: String) -> Result<Int, net.Error> {
    return connection.write("${line}\r\n".to_bytes())
}
```

- **What came before TLS never counts as if it had come with it.** Somebody in between can add a command behind `STARTTLS`. Whatever has come and was not read yet is taken for the beginning of TLS. A command is none, so this fails, and the
  connection is closed.
- If TLS fails, the connection is gone. Whoever wants to go on without it has to connect again, and should know that this is what an attacker would like.
- Halves have none of these methods. A program that wants TLS has to start it before `split`.
- TLS 1.2 and 1.3 are possible, and nothing older.
- If a service has `certificates` in its settings, TLS has to be ready within 10 seconds. Otherwise the program never sees the connection, and it does not count.

### Certificates

```
let certificates = net.Certificates.open("mail.pem", "mail.key")?
certificates.add("shop.pem", "shop.key")?
```

| | Does |
|---|---|
| `net.Certificates.open(certificate, key)` | reads both files |
| `add(certificate, key)` | adds another one. Clients get the one for the name that they ask for, and otherwise the first |
| `reload()` | reads all files again, for connections from now on |
| `net.Certificates.simulated(names)` | stands for some in a [simulated run](#simulated-runs), without files |

Like a database, they can be copied and given to tasks, and are always the same ones. Certificates last for weeks, and a mail server should run for longer. So a task calls `reload()` once a day. If a new file is broken or does not fit its key, that is an
`Err`, and the old ones stay.

## Contained errors

An error such as a position that is not in a List stops the program. That is right for most of them. But a program that delivers mail should not end because of one strange address. `contained` says so, for one task:

```
fn work(jobs: Channel<Job>) {
    for job in jobs {
        scope {
            let delivery = spawn contained deliver(job)
            match delivery.wait() {
                Ok(result) => match result {
                    Ok(_) => done(job)
                    Err(why) => try_later(job, why)
                }
                Err(stopped) => put_aside(job, "${stopped}")
            }
        }
    }
}
```

If `deliver` gives a `Result<Int, String>`, then `spawn contained deliver(job)` is a `Task<Result<Result<Int, String>, Stopped>>`. `Stopped` is built in:

```
struct Stopped {
    code: String    // "R0008"
    why: String     // "no element 3, as they go from 0 to 2"
}
```

- **Somebody has to say what happens next.** A Task that gives a Result [cannot be ignored](language.md#tasks). So the compiler reports it if nobody looks, or wants `let _ =` in front.
- With an error, the task ends where it is, with everything that it has started. Its values are freed, its connections closed, and a transaction without `commit` has not happened. This is the same as with `cancel()`.
- The report goes to stderr as always, and ends with `In a contained task. The program goes on`. `Stopped` only has the first line of it, for a log or a database.
- If such a task starts others that are not contained, an error in one of them counts for it. If one of them is contained itself, that one is the first to end.
- `net.serve` starts `talk` like this.
- `?` can turn it into an error of one's own, with [`from`](language.md#errors-of-another-type): `Bug(from Stopped)`.

**It is no way to deal with errors that are expected.** For a wrong input there are Results. `contained` is for mistakes in the program that nobody knows of yet.

These still stop the program:

| | Because |
|---|---|
| R0006, R0007 and R0017 | all others would have the same problem: no budget, no output, or nobody who can go on |
| An error in a function that C has called | C cannot be left in the middle |
| A mistake in C or with raw memory | nobody knows what is broken |

And two things can go wrong for others, although the task is gone:

- All tasks share the memory. One that needs too much can make others fail as well, until it is stopped itself.
- Somebody can wait for an answer from it through a channel, and never get one. `--seeds` finds this only if all tasks wait. So whoever asks a contained task should wait for the task, and not for a channel.

## Effects

`net.connect`, `net.serve` and `net.serve_with` have the effect [`net`](effects.md). `Certificates.open`, `add` and `reload` have `fs`. Reading and writing have none: a package that is given a connection can only talk to whoever is at its other end.
So a package with a protocol needs no `allow`, and its tests no network.

`contained` is no effect.

## Simulated runs

As with HTTP, no port is opened, and the network consists of the services in the program itself:

```
fn ask_for(item: String) -> Result<Bytes, net.Error> {
    let shop = net.connect("localhost", 7000, Duration.seconds(5))?
    shop.write("${item}\r\n".to_bytes())?
    return shop.read_until("\r\n".to_bytes(), 1_000)
}

test "the shop answers several at once" {
    scope {
        let server = spawn net.serve(7000, Shop { stock: ["tea": 10] })
        let tea = spawn ask_for("tea")
        let cake = spawn ask_for("cake")
        assert(tea.wait()? == "10".to_bytes())
        assert(cake.wait()? == "0".to_bytes())
        server.cancel()
    }
}
```

- **The seed decides into which pieces the bytes are cut,** and each piece takes a millisecond. A program that believes that `read` gives what the other side wrote at once works on one's own computer nearly always. Here, `--seeds`
  finds it.
- A service with `settings.host = "mail.example"` stands for this computer. So a test can play the other side.
- TLS changes only what `security()` says. No bytes are encrypted. `start_tls("mail.example")` gives `NotTrusted` if the other side has no certificate with this name.
- An error in `talk` or in any other contained task stops the program. Otherwise `--seeds` would hide what it has found.

### What goes wrong with `--faults`

| What | The program gets |
|---|---|
| There is no connection | `NotConnected` |
| It takes long until there is one, or until a piece arrives | the piece, or `TooSlow` |
| The connection breaks after any byte, in either direction | `Broken`. The other side has all that was sent, or a part of it, or nothing |
| A contained task is stopped anywhere, as if there were no memory left | `Err(Stopped)` with R0010 |

The first three happen to one in ten connections, and the last one to one in twenty contained tasks, without those of `net.serve`. This finds programs that deliver twice, those that count something as delivered too early, and workers that
leave a job half done.

## Choices

**A task for each connection, and not functions that are called for each event.** Protocols are conversations: first this, then that. In a task, they can be read from top to bottom. With events, the program would have to remember where it was.

**`read_until`, and not `read_line`.** What ends a line is for the protocol to say. In 2023, it turned out that somebody could hide a second mail in a first one, as some mail servers took a `\n` alone for the end of a line, and others did not. A function that
takes both would be convenient, and bring this mistake into every program.

**One owner, and not a connection that all tasks share, like a channel.** If two tasks read from the same connection, each gets some of the bytes, and that makes no sense to either. With one owner, the compiler knows. And `accept_tls` could not replace a connection that others still have.

**Halves, and no way to wait for two things at once.** A way to wait for whichever comes first, a line or a message, would be shorter for this one case. But it has to say what happens to the one that did not come first. Tasks and channels already have an answer to that.

**A time limit for a call, and not with `wait_at_most`.** That one stops the task, and the connection with it. But a server that has waited for too long wants to say so before it closes.

**`Stopping` is an error, and does not end the task.** For HTTP, `serve` itself can finish the requests. But only the program knows how to say goodbye in its protocol. In mail, whoever gets no goodbye does not know whether the last message has arrived, and sends it twice.

**5 seconds to say goodbye.** That is as long as clients have with HTTP. Docker ends a program after 10, so there is some time left for the rest of it.

**`start_tls_unchecked` exists, although HTTP has nothing like it.** Many mail servers have a certificate that is for another name, or from nobody whom the system trusts. Mail that waits for a right one would never arrive. Without this function, programs would send it
without TLS, which is worse. It has a name that one can look for, and `security()` never says `Checked` afterwards.

**`contained` stands next to `spawn`.** It changes the type of the Task, so it should be seen where the Task is made. As a word for the whole `scope`, it would be far away. And at `wait()`, it would be too late: the program has to know whether to stop when the error happens.

**The word is `contained`.** `spawn isolated` would sound as if other tasks were not, but no two tasks share anything that changes.

**No `try` and `catch`.** They would let a function go on with variables that are half changed. A task shares nothing that changes, so what is left after its end is whole.

**An error that is contained is a value, and not only a line in a log.** The [design for HTTP](http.md#choices) left open what happens next if a program does this for its own tasks. With a Result, the program has to answer that, and the compiler asks.

**`--faults` does not stop requests to `http.serve`,** although they are contained too. It would change what the seeds of existing tests find.

**No UDP.** DNS also works over TCP, and a server can have a program next to it that answers such questions. Until something else needs it, this is one thing less to simulate.

## In the compiler and the VM

- `Connection`, `Reader` and `Writer` become a third kind of value with only one owner, next to Tasks and transactions. The checks for copying are there. Unlike a transaction, nobody has to end them.
- The threads that look after requests today do the same for connections. Each stays with one thread. A task that reads waits for the network, as it does for a request now, and tries again when something has come.
- Connections share the limits of HTTP: 10,000 of them, and 256 MiB on their way. What the program does not read stays with the system, which slows down the other side.
- TLS happens in these threads too. `rustls` is already in the library for sending requests. Of it, only the part for servers is new.
- If a task has an error, the VM and native programs look for the request that it works for, from one task to the one that started it. A contained task is a second thing that they can find on this way. The rest stays: native programs unwind
  the stack, and only the first error is reported if several tasks fail at once.
- `spawn contained` needs its own instruction, so the bytecode gets a new version. `contained` is only special between `spawn` and a name, so a function can still be called that.

### What I tried

All of it is on a laptop, and outside of this project.

**The examples.** I wrote a stand-in for `std/net` in the language as it is, with channels as the network, where each byte arrives alone. The services on this page work with it, with 300 seeds each. TLS was only played there. For `contained`, a function that gives the
same type took its place, so this shows that the types fit, and not that errors can be contained.

**Bytes before TLS.** I gave `rustls` what a server can have read ahead:

| Before TLS begins | |
|---|---|
| nothing else | works |
| a command, and then the beginning of TLS | fails, and the program would see nothing of the command |
| only a command, or only an empty line | the same |

**What TLS costs a server:**

| | |
|---|---|
| To start, with an EC key (P-256) | 0.6 ms of calculating |
| To start, with an RSA key (2048 bits) | 3.0 ms |
| A connection that does nothing | 7.6 KB |

With at least 6 KB for a task, 10,000 clients that wait for mail over TLS would need about 140 MB, and 200 MB with two tasks for each. That does not include what the system needs. And an EC key is five times cheaper than RSA if many connect at once.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. `spawn contained`, in the VM and in native programs. *Test:* random programs in which contained tasks fail while they hold memory, wait, send or have a transaction. The others always go on, and nothing is left behind, also on several cores.
   Errors in requests do the same as before.
2. `std/net` in simulated runs: services, `connect`, reading and writing, halves, time limits, and the effect. A real run says that it is not supported yet. *Test:* random conversations give the same result with every seed, however the bytes are cut. A program that relies on
   the pieces is found.
3. The same for real. *Test:* the same conversations, with bytes cut anywhere, give the same as simulated ones. 10,000 connections stay open while others are answered. Clients that are slow, or never read, harm nobody else. After `SIGTERM`, each client gets its goodbye.
4. TLS for both sides, and certificates. *Test:* against OpenSSL, and against `smtplib` and `imaplib` of Python. Wrong certificates are refused. What comes before TLS is never seen after it. `reload()` changes the certificate while connections are open.
5. `--faults`. *Test:* a program that sends twice after a lost answer is found, and its seed repeats it. So is a worker that forgets a job when its task is stopped. One that does it right passes.
6. `examples/post`, a small server that takes mail and keeps it in SQLite. *Test:* Python sends it mail with TLS. It is killed again and again, and each message that it has accepted is there.

Left for later: agreeing on HTTP/2 while TLS begins (ALPN), and looking at the certificate of the other side, which a browser would need. TLS for `http.serve`, which would be a small step after this, certificates for clients, UDP, sockets in the file system, and a limit for connections from the same address. A service can count those itself until then. SMTP, IMAP and
other protocols do not belong into the language. They are packages.
