# Design decisions

## Made

**No `async` or `await`.** Any function may wait, and only its own task pauses.
CSVM keeps calls in its own memory, not on the native stack, so it can set a task
aside at any point. Functions therefore never split into two kinds.

**References are not values.** They cannot be stored in structs or returned.
Parameters are read-only by default, or marked `mut` or `take`. This removes
lifetime annotations. Shared data uses an explicit `Shared<T>` or ids.
*Status: implemented, except `Shared<T>`.*

**Structs, lists and maps move; plain values copy.** Copying them can be expensive,
so it is written out as `copy(x)`. Strings never change and share their text, so copying
one is cheap. A small struct can say that it is `Plain`, and is copied as well.

**`mut` is written at the call, `take` is not.** Forgetting that a call changes
a variable goes unnoticed. Forgetting that it takes one is a compile error as
soon as it matters.

**Structs live in registers.** No allocation and nothing to free. The cost is
that passing a struct copies each of its values, hence the limit of 256.

**One tool, `cns`.** `csc` is the C# compiler, and CSP usually means Content
Security Policy.

**Int overflow stops the program.** Silent wrap-around corrupts data.

**No implicit conversions.** Mixing Int and Float is an error with a suggested fix.

**Decimals are a type of their own, with literals.** Money in Floats is wrong in ways that show up
late, and money in cents needs care in every place. `19.90d` is as easy to write as the
wrong thing. A `d` is needed, because what a number means should not depend on what is around it.

**Decimals have 34 digits.** That is what IEEE 754 and several databases use, and more than
any currency needs. A limit keeps a Decimal in two registers, so that arithmetic allocates nothing,
and the cost of an operation does not grow with the number. Digits that do not fit
are rounded and not an error, or `1d / 3d` and compound interest would be impossible.

**`round` goes up in the middle.** That is what people learn at school and what most invoices need.
Bankers' rounding has a name of its own, `round_even`, since those who need it know.

**A Date is not a Time.** A birthday or a due date is a day, wherever one is. In languages with one
type for both, such dates shift by a day when someone converts between time zones.

**A Time is a moment, always in UTC.** So two of them can be compared, and the text of one is
understood everywhere. Time zones are for showing times to people. They need a database
that changes several times a year, so they belong in a package.

**A Duration is no number.** `wait(5)` does not say five of what, and `wait(Duration.seconds(5))`
does. There are no literals such as `5s`, because `5d` is already a Decimal.

**The clock belongs to whoever runs the program.** The VM asks for the time instead of looking
itself. That is the first piece of being able to repeat a run exactly.

**Json is an enum like any other.** It works with `match`, and nothing about it has to be learned.
Only reading and writing it is part of the VM, as that has to be fast.

**Numbers in JSON are Decimals.** Prices arrive as they were written, and large ids keep all their digits.
With Floats, 0.1 and 9007199254740993 would both become something else.

**Reading JSON is strict.** Readers disagree on which of two fields with the same name counts, and that
has been used to get requests past checks. So this is an error. Text that is nested deeply is
one too, because it could stop a function that calls itself.

**All bytecode is verified, including our own.** A compiler bug then shows up as
a rejected module instead of undefined behaviour.

**`unsafe` only where C and Rust meet.** For a long time there was none at all, and measurements were to be the only
reason to change that. [Native programs](native.md#what-i-measured) are that reason: they calculate 12 to 28 times as fast, and
cannot call the library in Rust without it. It is allowed in `cns-runtime`, and in `cns-windows` for functions that only Windows
has. Those are so few that nobody could measure them, but there is no other way to hear of Ctrl-C there.

**Enums move only if something inside does.** A status or an `Option<Int>` would be
tedious to use if every read took it away.

**Patterns name parts of the value; they do not take them out.** What happens
to the name decides: looking at it changes nothing, and giving it away moves it.
So `match` needs no separate forms for borrowing and taking.

**A Result cannot be ignored by accident.** That makes `let _ =` the visible
sign that an error does not matter.

**`list[i]` stops the program, `list.get(i)` gives an Option.** The first is for
when a missing element is a bug, the second for when it is expected. The same goes
for maps.

**Methods that change a List or Map are not marked at the call.** Their names say
so, and there are only six: `push`, `insert`, `add`, `pop`, `remove` and `sort`. Methods written in
cns-lang work the same way, so that `stack.push(1)` looks the same for every
type. The value before the dot is what the call is about, while a change to
one of the arguments is easy to miss.

**Methods are written inside the type.** Everything about a type is then in one
place, and a separate `impl` block would have to repeat its name and parameters. It also
means that only the file of a type can add methods to it.

**A type has a text form only if it says so.** Printing every field by default would
put passwords in logs. `to_string` is a normal method, so there is no other
mechanism to learn.

**Positions in a String count characters.** Counting bytes is faster, but then
a position can be in the middle of a character, and mistakes only show up with text that is
not English. The VM remembers whether a String is plain ASCII, in which
case there is no difference in speed.

**A String has no `text[i]` and no loop of its own.** What an element would be is not
obvious: a byte, a character, or a String. `chars()` and `slice` say it.

**`parse_int` gives an Option, `to_int` does not.** Text usually comes from outside, so it
is normal that it is not a number.

**Strings are ordered by the numbers of their characters.** The order in a dictionary depends
on the language, and changes between versions of its rules. This one is always the same, so
it is fit for keys and files, but not for showing names to people.

**Maps keep the order in which entries were added.** A program then does the same
thing on every run, which replaying failures depends on.

**A loop goes over the List or Map as it was at the start.** Changing it inside the
loop is safe and has one meaning. It costs a copy only if it happens.

**Lists and maps count references.** Values cannot contain themselves, so there is
nothing that only a garbage collector could free, and no pauses.

**All memory for strings, lists and maps is metered.** A program that uses too much
is stopped, instead of taking the machine down.

**Generic code is compiled once for each set of types.** Values live in registers
according to their type, so shared code would need every value to be boxed. The
price is more bytecode.

**Generic code is checked once, as written.** Mistakes show up in the function,
not in its callers, and changing a function's body cannot break them. This is why
what a type must be able to do has to be written down.

**Six constraints, built in.** `Equal`, `Plain`, `Key`, `Sortable`, `Number` and `Text` cover what the
operators do. A type written in cns-lang can have `Text`, by way of `to_string`.
Anything else is a trait.

**A type says which traits it has.** Methods with the right names are not enough, because
they may mean something else. A missing method is then an error at the type, once,
and not at every use. `Text` is the exception: `to_string` can mean only one thing.

**Traits are given in the declaration of a type.** There is no `impl` block, so everything
about a type is in one place, and two files cannot disagree about it. The price is
that a type from another package, or a built-in one, has to be put in a struct to
give it a trait.

**A type has each trait once.** The types in a generic trait can then be worked out:
from a `Memory` that is a `Repository<User>`, the compiler knows what is stored.

**Traits are not types.** A value with a type that is only known when the program runs
would need to be boxed, and its calls looked up. An enum covers the cases where the
types are known. This can be added later without changing what exists.

**A type that names a trait also has what that trait requires.** Writing `Saved` is enough
if `Saved` requires `Keyed`. Repeating the rest would add nothing, since a missing
method is an error anyway.

**Default methods are checked once, as written.** Like other generic code, they know
nothing about the type except its trait, so a mistake shows up in the trait. If two
traits offer a body for the same function, the type decides, not the order in which the traits are written.
Only a trait that requires the other one goes first, because it was written with
the other in mind.

**Types are not written in calls.** `first<Int>(items)` would be ambiguous with two
comparisons, and a declared variable says the same.

**A file is a module, named after where it is.** A `module users` line at the top
would only repeat that, and could disagree with it.

**Imports bring in modules, not single names.** `orders.total(...)` shows where
`total` comes from, and there is one way to write it.

**Private unless marked `pub`.** Using something from another file is then a choice
of whoever wrote it. The fields of a `pub` struct are `pub` too, since most structs
in a backend only carry data. Functions in a type are private unless marked, like
other functions.

**Fields are hidden with `private`.** The few fields that need protection are the ones
worth pointing out, so those are marked and not all the others. It hides them from other files,
not from other code in the same file, because the file is the unit that is
private everywhere else. A struct with such a field can only be made in its own file,
so its functions can make sure that every value of it is valid.

**Import paths start at `src`.** The same module has the same path everywhere, and
moving a file does not change what it imports.

**`common.toml` knows only what is implemented.** Anything else in it is an error,
so that a setting without effect is noticed.

**A package is used under the name that `common.toml` gives it.** So a project can
solve a clash of names by itself. The name may not hide a file in `src`, or be hidden
by one: that is an error, because adding a file could otherwise change what an
import means.

**Only packages that are listed can be imported.** Otherwise a project would depend on what
its packages happen to use, and stop working when they change that.

**Packages cannot use each other in a circle.** Files can, since they change together.
Packages are there to be separate, and allowing circles later would break nothing,
while forbidding them would.

**Everything `pub` in a package can be used from outside.** There is no way yet to share
something among the files of a package only. That can be added when packages get large
enough to need it.

**Numbers and objects have registers of their own.** Verification proves the type of
every register, so a number needs no tag saying what it is, and nothing has to be
freed when it is overwritten. That made programs 1.1 to 1.8 times as fast, and lists of
numbers half as large, without any `unsafe`. The price is that a mistake in the
verifier can go unnoticed for numbers, which is why the tests run with tags.

**In the VM, tasks take turns in one thread.** Reference counts that are safe between threads cost about 10% in programs with
strings or JSON, and a run could not be repeated. The [design for tasks](tasks.md#choices) has the reasons for this and
for the other rules.

**A Task is a value, but it cannot leave its scope.** So it can be in a List or a struct, and still nothing
runs after the function that started it has returned. The compiler goes by the type: whatever can hold a Task has to stay.
That also forbids a few things that would be fine, such as taking a Task out of an outer List in an inner scope.

**A task that is stopped cannot notice it.** Code that runs while stopping could wait, fail or start tasks.
As a task shares nothing that changes, there is nothing to clean up.

**`wait_at_most` stops the task.** Otherwise it would go on using memory and connections for a result that nobody
looks at.

**With a simulated clock, only waiting takes time.** Time that depends on how fast the computer is would make each run
different. The two clocks give the same results as long as the time goes into waiting, which it mostly does in a backend.

**Time limits do not follow the clock on the wall.** They go by one that is never set back or ahead. Otherwise a
correction of the time could end all of them at once, or make them an hour longer.

**A channel gives a value to a certain task.** The other way is to wake a task that then looks for itself. If it is stopped
in between, nobody knows that the value is still there. It would also let a task that comes later take the value first.

**Closing a channel while somebody waits to send stops the program.** The value could not arrive any more, and dropping
it without a word would hide the mistake: the channel was closed before all senders were done.

**A channel cannot carry a channel of its own type.** It could be put into itself, and counting references would
never free it. Every other type is still possible, so a request can bring the channel for its answer.

**A loop over a channel that nobody closes is found while running.** The compiler cannot tell who sends last. The report
names each task and where it waits.

**`wait_all_ok` gives the first error in the order of the tasks.** The error that comes first in time would be there
sooner, but it could be another one in each run. The tasks after the one that failed are stopped, because nobody
can get their results any more.

**`scope limit` makes `spawn` wait.** The other way is a queue of calls that have not started. That would take memory for
each, and a loop over a million things would be done long before the work is.

**`assert` is always checked, and shows its condition.** If a mistake only stopped the program while testing, it would do
its damage when it matters. There is no text to write, since the condition says what was expected.

**Half of the seeds only have turns of one step.** In the others, turns are of any length. With only those, two tasks
that send twice each changed places every time in 1 of 900 seeds. Now it is 1 of 16, and two tasks that take
two channels in a different order get stuck in 1 of 4 seeds instead of 1 of 22. Mistakes that need one task to be far
behind became half as common, but still show in 1 of 10.

**A simulated run does not change the disk.** Otherwise each seed would start with what the one before it left behind, and
no run could be repeated. It reads the real files, because the program was written for those. At the end it says what would
have changed, so that nobody looks for a file that is not there.

**Files hold up all tasks.** The [design for effects](effects.md#choices) has the reasons. A task can therefore not be
stopped in the middle of writing.

**Effects are not written in the source.** The compiler finds them, and packages are where they matter. A method called
through a trait counts for the code that chose the type. The [design](effects.md#choices) has the reasons for both.

**`cns effects` looks at all functions, not only those that `main` leads to.** What `main` calls changes with every edit. `none`
should mean that nothing in these files can use the disk, whatever the program calls next. That is also why a package of which
nothing is imported is not `none`: nobody looked at it.

**`cns effects` also works for a project that is not allowed something.** Whoever has to decide about `allow` wants to see first
what the package does. The errors come after the table, and the exit code is 1.

**The help for a missing `allow` is the whole line to write.** It keeps the path that is there. A package that is not listed yet
gets a line with the path to it and a name that is still free. A test follows this advice until the project compiles.

**A file that is too large is an error, not the end of the program.** With a String that a program makes itself, the size is its
own doing. A file comes from outside, and there is a Result to say so.

**Pipes and devices are no files.** Reading one can take forever, and no other task could go on meanwhile.

**The standard library is written in the language, and hidden.** `std/http` is a file like any other, with a few functions without a
body that the VM has. But nobody wrote it for their program, so it does not appear in reports and ways to an effect. The error is
shown where the program called it.

**An error in a service ends only the request, except in a simulated run.** There somebody looks for mistakes, and a 500 that
nobody reads would hide one. The [design for HTTP](http.md#choices) has the other choices.

**A simulated request takes a millisecond.** Without that, a test would have to know when the server is ready. With a random time,
tests that expect a certain time would only work with some seeds. The order in which requests are answered is random
with a seed anyway, because the tasks are.

**`serve` counts all requests that the program got.** It makes no difference whether they were answered with 200, 500 or, because
they had to wait too long, 503. Those that the server refuses itself are not counted, as the program does not know of them.

**When the program is told to stop, only `serve` ends.** The rest of the program may have something to finish, such as writing a
file. A second Ctrl-C is there for programs that do not come to an end.

**A server that has too many connections closes one that is idle.** Otherwise 10,000 clients that do nothing could keep all others
out. An idle connection is safe for a second, as a request may already be on its way.

**A request that ran out of time is only a `NoAnswer` if it went out.** Without a connection, nobody can have seen it, and the
program can try again without a doubt. The VM and the network could each believe that they were first, so one flag decides.

**A request is only sent twice if it only reads.** Many libraries also repeat `PUT` and `DELETE`, as doing these twice should
make no difference. But then the second answer can be a 404 for something that worked. The program knows better what to do.

**An answer that ends with its connection has to end properly.** With TLS, the other side can say that this was the end. If it
does not, somebody may have cut the answer, and it is a `NoAnswer`. Most answers say how long they are, and then it makes no
difference.

**Answers are read less strictly than requests, where nothing depends on it.** With a length and chunks, the chunks count, as for
most programs. The connection is not used again after that. So nobody can hide something in one answer that looks like the next.

**What nobody has asked for yet costs memory too.** A program can send the same large String a thousand times, and there is only one
of it. But each request on its way is a copy, and that has to stay within `--memory`.

**A request can arrive after the program has given up on it.** In a real network, it can wait somewhere for a while. If
`--faults` left this out, a program that asks whether its payment arrived, and pays again if not, would seem to be right.

**One request in ten goes wrong with `--faults`.** With half of them, programs that try again a few times would mostly run out of
tries, and what comes after a success would hardly be tested. With one in a thousand, most seeds would show nothing.

**The seed decides about faults and about the order apart from each other.** Both have a random generator of their own. So a
program that sends one more request does not get another order of its tasks just because of that.

**Without a service, there is no simulated fault.** A program that is told that a connection broke would believe that somebody
may have seen its request. That is only true if somebody is there.

**Speed is compared with jumps in the same places.** On many Intel processors since 2015, a jump that
crosses a 32-byte line is slow. Any change to the interpreter moves all jumps, which made the same instructions up to
25% faster or slower. Builds with `RUSTFLAGS="-C llvm-args=-x86-branches-within-32B-boundaries"` can be compared.

**The library for native programs is inside of `cns`.** It would be smaller next to it. But then there are two files that have to
fit together, and each build has to find the second one. With HTTP, TLS and SQLite it is 12 MB.

**A program only contains what it needs.** The linker finds out what that is, piece by piece. At first, every program with HTTP
also contained SQLite: tables of both had the same name in the library, and so counted as one piece. Now they stay apart, which saves 2 MB.

**What a native program cannot do yet is an error, and not a hole.** The other way would have been to run these parts in
a VM inside of the program. That would be slow where nobody expects it, and would have to be taken out again.

**An error in a request takes the stack apart from outside.** Such an error can be in every calculation, and checks for it after each call
would be in the way of all programs with a server. With exceptions, as C++ has them, the program does not notice them until one
happens. I compared 17 programs with and without: none was slower, and they are 1 KB larger. A program ends as before if the error is not in a request.

**Only the library for native programs has exceptions.** For the VM, they made simple loops 60% slower, so `cns` itself is built without.

**Memory is checked before anything changes.** An error in a request leaves everything else as it is. So a function that needs
memory for two things makes sure that there is enough for both, and only then begins. If there is not enough to make a map smaller after
something was removed, it stays as large as it is. And if the system itself has no memory left, the whole program ends.

**The place of a call is noted only where the program can stop.** Writing it down before each change of a List cost a
third of the time in short loops. Now this happens only if the List has to be copied, as nothing else can fail there.

**A report never collects all calls.** A native program can have millions of them. Only those at both ends are shown, so only those
are looked at.

**Native programs have what a debugger needs.** It takes no time while running and makes them 1 to 3% larger.

**What the C compiler made is kept for all projects in one place.** It could also be in a folder of each project. But a program
can be a single file, and nobody wants a new folder next to it. Each file there has a name that is made from everything it depends on, so none is
ever out of date, and two projects can use the same one.

**Small functions are copied into each file that calls them.** The C compiler only looks at one file at a time, and a call between two
of them would cost more than what a small function does. At first, up to 40 steps of the compiler counted as small. Then a program
of 10,000 lines ended up in a single file, and each change took 27 seconds instead of 4. Now it is 20, without loops.

**The VM and native programs share the code that decides who is next.** Two versions would do the same only as long as nobody
changes one of them. What a task holds is different in both, so only that is written twice. The same goes for who waits for which
request or database, and when somebody gives up.

**The tests of real programs are the same for both.** They are in one file, and a second one runs all of them again with native programs. So
what is tested for the one can never be missing for the other.

**Nothing keeps the stacks of two tasks apart.** Usually, there is a page between them that nobody can use, so that a program crashes before it
writes to the next one. For the system, each of these pages splits the memory into more pieces, and many systems allow only 65,530
of those. That would be less than half of the 100,000 tasks. As every function that calls others looks how much room is left, there is no need for
it. The tests do have these pages, and so would show a mistake.

**Stacks are kept for the next tasks.** At first, all but 16 were given back to the system. Then a program that started 80,000
short tasks took 245 ms, longer than in the VM, and most of that was the system getting the memory ready again. With 1,024 it is 35 ms. Only
16 KB of each stay, or a few tasks with deep calls could take up 1 GB for good.

**Only tests can change the clock and the order of tasks in a native program.** They have to, or they could not compare each of them with the VM.
But a program that people use should not do something else because of a variable that somebody has set. So this is only there if the C is
compiled for tests.

**A failed transaction ends at once.** It could also stay open until the program is done with it. But the others would have to
wait for something that is never kept.

**After an error, a transaction gives the same one for everything.** So a program that ignores one of its Results cannot commit the
rest. PostgreSQL does the same, but its later errors no longer say what went wrong.

**The compiler only asks whether a transaction can be committed at all.** On some paths, a missing `commit` is right: that is how
a function changes its mind. A warning for each of those would mostly be wrong.

**Waiting for a database ends after 10 seconds.** A task that waits for its own transaction would otherwise wait forever, and one that
waits for another would hold up a request for longer than most clients do.

**Commits share the way to the disk.** If each has its own, there are 213 in a second on my laptop. So SQLite only
writes them to its log, and a thread of ours makes sure that the log is on the disk before the program hears of it. That
counts for all that were written before, and a small test in Python got to 4,221 in a second. Collecting several transactions into one of
SQLite would be about as fast, but then one that fails would undo the others.

**Reading can wait for the disk as well.** Otherwise a program could tell somebody about an order that is gone after the power
has failed. Inside of a transaction this only happens at the `commit`, so not every query in it has to wait.

**After an error of the disk, a database is over.** Some systems forget what they could not write, and say the next time that all is well.
Nobody knows then what is on the disk, and only opening it again can tell.

**A program cannot read the file of its own database.** This is a strange rule. But on Linux and macOS, closing a file also ends the
locks that SQLite has on it in the same program. Then another program could remove the log while it is still needed.

**The log can hold up those who change something.** SQLite can only start again at the beginning of its log when nobody reads for a
moment. With long queries that always overlap, it grew by 3 MB in a second, without an end. So from 64 MB on, changes wait for up to a
second until those that read are done. If that is not enough, they try it again when the log is twice as long, and wait a little longer.

**A thread for each connection to a server.** The first plan was to use the event loop that HTTP has. That is made for thousands of
connections. Here there are ten, and the threads that SQLite needs could do it with little new code.

**Ten connections.** A server with PostgreSQL is fastest with a few for each of its processors, and it only allows 100 for all programs. More
of them would mostly wait for each other.

**A String has no type of its own for PostgreSQL.** If it was a `text`, a query could not compare it with a `uuid` or an enum
without saying so each time. Now it acts like a text in quotes, which everybody knows from SQL. The price is that PostgreSQL sometimes cannot
tell the type, and the error says what to write then.

**A query for rows starts without the right to change anything.** Many programs only read, and then the server has less to do. Those that
change something, such as `insert ... returning`, run twice the first time only.

**`md5` is not good enough for a password.** Whoever sees what the server has stored can sign in with it. PostgreSQL has had something
better since 2017, and warns about the old way since version 18.

**No URL can turn off TLS for another computer.** Most programs have a setting for that, and it stays after the test for which it was
needed. A certificate of your own takes one more word in the URL.

**The queries for MySQL say of which type a value is.** Without that, `select ${5}` gave a text or a Decimal, depending on the query.
Now each value is in a `cast`, except for texts and in a few places where MySQL only takes the value itself, such as after `limit`.

**A step for MySQL is written down before it starts.** MySQL cannot undo a `create table`. If the note only came afterwards, a program that
ended in between would do the step again, and fail or change something twice. Now it finds a step that was started and never
finished. It could try to find out how far that got, but it would be a guess, and about somebody's data.

**MySQL from 8.0.19 on, and not MariaDB.** Older versions do not say in which table something exists already, and nobody makes them safe any
more. MariaDB has other ways to keep passwords, sort texts and wait for others. It would be a fourth database, with all tests.

**On the same computer, a false server could get a password for MySQL.** MySQL only shows its own key, and nobody can tell whose it is. PostgreSQL
has to prove that it knows the password as well. With TLS on the same computer, each test database would need a certificate. So it is for
those who ask for it with `ssl-mode`.

**Whatever a server says can be wrong.** It can be a false one, or something in between can change it. So a length only counts when so
much has come. A test that changed single bytes found that a program stopped because of a row of 4 GB that did not exist.

**In a simulated run, only one query at a time.** The first idea was to let a query wait on the server while the others go on. But then it goes on
at the same moment as others, and the server decides who is first. Now it is taken back and repeated later. In PostgreSQL, a transaction can go
back to the point before the query and still sees what it saw at the start, so the result is the same as if it had waited.

**A database for each run, and not for each program.** To make one takes most of the time of a run. A program could use the same one for all seeds, with
all tables emptied in between. But then a run could depend on what the ones before it have left behind, and `--seed 7` alone would not
be what `--seeds 7` has found.

**The server for tests is an option, and not in `common.toml`.** Its URL has a password in it, and is different for each computer.
Whoever has a program that connects to a real database can try it without changing anything, also if the URL comes from `Env.get`.

**Calls to all databases go wrong in the same way with `--faults`.** SQLite alone never gives `NotSent`, and hardly ever `NoAnswer`. But most
tests use it, also those of programs that have a server later. So this is a layer between the program and any database, and knows none of them.

**One call to a database in twenty goes wrong.** For requests it is one in ten. But a transaction has about five calls, and with one in ten,
four in ten transactions would fail.

**A change can arrive after the program has given up on it,** as with requests. A server can still be busy with a `commit` when
the connection breaks. If this was left out, a program that looks whether its payment is there, and pays again if not, would seem to be right.

**An answer from a database can be late, but by less than 10 seconds.** This finds programs that take a time limit for a sign that nothing
has happened. If it took longer, a single late transaction would make all others give up, and a test would mostly show that.

**Opening a database never goes wrong with `--faults`.** Nearly every test starts with it, and could only stop if it failed. What a program does
without its database is easy to try, with a wrong URL.

**The seed decides about databases apart from all else,** also from requests. So the same requests go wrong as before
when a program gets a database.

**MIT or Apache 2.0, and everybody can choose.** Both let anybody use the language, also in companies and for programs that are not
open. Apache 2.0 also gives the right to use patents of those who contribute, but does not go together with version 2 of the GPL.
MIT does. Rust and most of its libraries do the same.

**The tests for each change run on computers by GitHub.** The project is there already, so nobody needs a server or an account for this. Each step is a
command that does the same at home. So another service could take over with little work.

**The tests for each change have a fixed version of Rust.** A new one often has new lints. With the newest version, they would fail on a day on which nobody has
changed anything. The price is that somebody has to change a number now and then.

**A pattern says which tests run where.** Native programs take as long as all the rest, so they are on another computer. With a list of names, a new file with
tests would be missing until somebody notices.

**macOS only when asked.** As long as the repository is private, a minute on a Mac costs ten times as much as one on Linux. And nobody knows yet what works there.

**A download is a folder with `cns`, the licences, and [a library](other-systems.md#how-it-works) for each system that programs can be for.** `cns` needs nothing
that has to be installed, so there is no installer, and nothing that runs as an administrator. Whoever makes no programs for others can also take only the one file. The licences of all
libraries have to go along, also with native programs that somebody gives to others. A script collects them. It stops at a library whose licence nobody has looked at, so none gets in unnoticed.

**Built on an old system.** A program for Linux starts only where the C library is as new as where it was made. Ubuntu 22.04 is the oldest one that GitHub has. The
build stops if `cns` needs more than that.

**A release is a draft first.** A tag is made quickly, also by mistake, and what is public once has been seen. So the last step is by hand.

**`test` is a word of the language, and tests stand next to the code.** A name for a test is a sentence, and it can use what is private in its file.
[The design](tools.md#choices) says more about this and the other choices for `cns test` and `cns fmt`.

**`cns test` tries 100 seeds without being asked, but only one if the seed decides nothing.** The VM knows: there was never more than one task
that could go on, and nothing asked for a random number. So nobody has to mark the tests that need many runs.

**An error without a text form still says something in a test.** `?` stops a test with any `Err`. If its type cannot be shown, the name of the variant is,
or that of the type. Otherwise, people would have to write a text form only to use `?` in a test.

**`cns fmt` works on tokens, not on the tree.** The tree has no comments and no line breaks, and both have to stay. Afterwards it reads its result again. If that
is not the same program with the same comments, it writes nothing.

**`cns new` makes little.** The name, a program with one test, and what Git should leave out. Nobody has to delete anything before they start.

**`cns lsp` is a part of `cns`.** So an editor and a terminal never disagree about the same code. It speaks a protocol that most editors know, and checks everything again after each
pause in typing. [The design](editor.md#choices) says more about this.

**A project cannot say which `cns` an editor starts.** Otherwise, opening a folder from somebody else could start any program in it.

**SQLite says whether a query is right, not the compiler.** It gets the tables from the steps of the program, in memory, and prepares each query that it knows. So the answer is
that of the real run. [The design](queries.md#choices) says more about this, and about what is not checked.

**`null` only counts if a value was there before.** The compiler makes up rows and runs the query with them. A `null` can then come from what is in these rows, as in `date(day)` if the
made-up day is no date. So it has to see a value first, and then `null` for the same rows, with one of them gone or `null` in one column. This misses some mistakes, but is never
wrong about a program that works.

**For a query in several parts, a function has to work with all its arguments.** The compiler follows every way through the function, and does not look at who calls it. So
`insert into items values` with nothing behind it is an error if the List can be empty, also if nobody calls it like that today. If two conditions have to do with each other in a way that
the compiler does not understand, it says nothing instead. [The design](queries.md#choices) has the rules for this.

**On a server, no query runs only to be checked.** SQLite can try out each query, as its database is in memory and nobody else sees it. On a server, a query could read files or end the work of
others. So PostgreSQL and MySQL are only asked what they think of it, and know less about `null`. Where they do not know, the compiler says nothing.

**A server only checks queries if somebody names it.** With the URL from the program, `cns check` would make databases on whatever it finds there, and that can be the one of the customers. And
without a server, it should still work. So it then lists these queries as not checked, instead of failing.

**What only looks for mistakes cannot write files.** To know the tables, `cns lsp` carries out steps from a project that nobody has run yet. In a test, one such step wrote 2 GB of
temporary files, although its database was in memory. So `cns lsp` and `cns check` give SQLite a limit for its memory that holds for the whole process, and with it no files. The other
commands cannot have this limit, as it would also be there for the databases of the program.

**A `main` with a result is called by a function that the compiler writes.** It is a `match` with the exit code on one side and the text of the error on the other, in the
language itself. So the text form of an error, the ownership check and native code need nothing new. No report shows this function, as nobody has written it.

**An exit code of 256 stops the program.** The system only keeps the last 8 bits, so 256 would be a success. Then `Ok(mistakes.len())` would say that all went well when there are 256 mistakes.

**`?` only changes an error where an enum says `from`.** It is one step, and never a search for a way through several enums. So whoever reads `Database(from sql.Error)` knows
all that `?` does, and a new variant somewhere else changes nothing. Two that could be the same type in a generic enum are an error where the enum is declared, and not where somebody
uses it with such a type.

**`if let` and an `if` with a value are a `match` inside the compiler.** So native code, the ownership check and the check of queries only had to learn that an arm can also be for a
number or a text. The words are those of Rust, as most people who meet them here will know them from there.

**An `if` has a condition or a pattern, but not both.** `if let Some(a) = b && a > 3` would need rules for which names exist where. A second `if` inside says the same.

**`match` compares only with what is always the same.** A name in a pattern stands for something new. If it could also be a variable to compare with, one could not see which of the two it is.

**New methods of Lists are written in cns-lang.** `contains`, `slice`, `add` and `sort` for one's own types are in `std/lists`, which no program can import. So they are right for
native programs, simulated runs and all types from the start. A List of numbers still uses the sorting of the VM, which is 100 times as fast there.

**`Sortable` on a struct is only for `sort`.** In a function with `T: Sortable`, values are copied and compared with `<`. If a struct could be a `T` there, both would need a second meaning. Whoever
reads `a < b` can still be sure that these are numbers, texts or times.

**`Plain` is one word for three things.** Being copied, having `==` and being a key go together: each needs fields that are like that too. With a word for each, most small structs would have
all three.

**A `Plain` struct cannot have a List in it, though both could be copied.** Copying it would take as long as the List is, and nobody would see that in the code.

**A struct with a Float is `Plain`, but no key.** `0.0 / 0.0` is not equal to itself, so an entry with such a key could never be found again.

**Reading input is no effect.** What somebody types is meant for the program, just as what it prints is meant for them. Arguments belong to `env`, as passwords can be in both.

**Simulated runs read no input.** A run that somebody can repeat with its seed cannot depend on what was typed. As it is always at its end, a program that waits for lines
does not get stuck, and `--seeds` can run it many times. A test that needs lines gives them to a function.

**A constant is calculated by the compiler, with the code that the VM uses.** So `1d / 3d` has the same digits in both, and an overflow is found before the program runs. A test compares
random calculations as a constant, in the VM and in a native program.

**A constant cannot call functions of the program.** Then the compiler would have to run programs, and one that never ends would keep it busy forever. What needs a
function can be calculated at the start of `main`.

**Only what is copied can be a constant.** `NAMES[0]` with a List as constant would either copy the List each time, without anybody seeing it, or share something that nobody owns.

**A constant can be a pattern, though a variable cannot.** It is always the same, which is what `match` needs. A name that is no constant is an error there, so a
typing mistake cannot turn it into something that matches everything.

**A function as a value is a number, and the compiler writes the function that chooses.** For each type such as `fn(Int) -> Int`, it knows all functions that the program names as a value.
The number is the position among them, and a hidden function finds the right one with a few comparisons. So a wrong address cannot exist, the VM and the check of a finished
program needed nothing new, and C can put the calls into each other. In the VM, a call through a value took 72 ns instead of 44, with three functions to choose from. Natively, there was no
difference. With hundreds of functions of the same type, a table of addresses would be faster. Then this can be changed without anybody noticing.

**What a function does counts for whoever names it, and not for whoever calls the value.** The one that calls it cannot know what it gets, and the one that names it does. It is the same rule as for
the methods of an open type. So a package that sorts or repeats something stays without effects.

**There are no functions without a name.** One that remembers variables has to say whether it copies, reads or owns them, and until when it may be used. That is a large part of what makes
Rust hard to learn. A name also says in the report of an error where it happened. The price is that some functions get a parameter more.

**Small numbers are Ints and Floats while the program runs, and only the compiler knows more.** A UInt8 in a register or a List has 64 bits, as an Int has. So Lists, Maps and channels
needed nothing new, and each calculation only has to look whether the result fits. The price is that a `List<UInt8>` takes 8 bytes for each in the VM. Natively, a List has them as an Array does, see below. In the VM, a calculation takes about 5 ns more than with an Int, and natively there was no difference.

**A Float32 is calculated with 64 bits and then rounded.** For `+`, `-`, `*` and `/`, this gives exactly what a processor gives with 32 bits, and a test compares it with Rust. Natively, it takes 3 ns
more for each step than a Float. If a game ever needs that, C can calculate with its `float`, with the same results.

**A List of small numbers is small in native programs, and not in the VM.** At first, only Arrays were, as their size says that somebody thinks about memory. But a picture or a font has no size that is known before. 30 million UInt8 took 237 MB and 0.19 s
to add, and now 32 MB and 0.06 s. No program can tell the difference. In the VM, each element stays a word of 64 bits, which keeps it simple: it is for trying things out, and large data is for native programs.

**`to_bits` gives the same for every NaN.** There are many of them, and Intel and ARM make another one for `0.0 / 0.0`. Otherwise, a program could do something else on another computer, or in the VM. Who puts something of their own into the bits of a NaN, as engines for
JavaScript do, keeps that in a UInt64, and only makes a Float of it if it is one.

**One place says how each type calculates.** `whole.rs` is used by the VM and by the compiler for constants, and C does the same with its own types. A test with random calculations of all types compares
the three with Rust's own numbers. It found two mistakes, which the compiler reported twice.

**A number in the source fits itself to what is around it, and a variable does not.** `red + 55` has only one meaning, and `to_uint8(55)` each time would hide what the code is about. A variable
has a type that somebody chose, so mixing two is a question that the compiler does not answer.

**`&` next to `==` or `+` is an error.** In C, `flags & 4 == 0` compares first, and in Python it does not. Both are right for those who grew up with them. With parentheses, nobody has to know.

**How far bits are moved is always an Int, and can be all of them.** `1 << 64` is 0, as all bits have left. C leaves open what happens then, and processors do different things. Anything beyond that is
a mistake, so it stops the program.

**A UInt64 cannot be in a column.** SQLite and PostgreSQL have nothing that is large enough. Half of the numbers would come back below 0, or as an error on the day of the first large
one. `Int.low(n)` says that somebody knows this.

**`Bytes` is a type of its own, and not a `List<UInt8>`.** A List belongs to somebody and can change, so an image that ten requests want would be copied ten times. It also takes 8 bytes for each
in the VM. Bytes are like a String: shared, never changed, and as large as the file. Who wants to change some goes through `to_list()`, and sees what that costs.

**In the VM, each byte is a call of a native function.** A loop over Bytes takes 33 ns for each, and one over a List 21 ns. Natively, it is less than 1 ns, as C reads them directly. An instruction of its own could make the VM
as fast as with a List, but whoever goes through millions of bytes wants a native program anyway.

**`bytes[0]` is an Int, but `to_list()` gives UInt8.** The first is for reading, where `bytes[0] * 256 + bytes[1]` has to work. The second is for writing, where anything above 255 is a mistake.

**Bytes have no text form.** `[137, 80, 78, ...]` helps nobody, and a million of them in a log harm. `print(bytes.len())` is what most people want. An `assert` that compares two of them only says that they differ.

**A body over HTTP stays a String, with `bytes()` next to it.** Two kinds of bodies, or a body that is always Bytes, would make each service with JSON longer for the few that take images. So a body that is no text
is an empty String, and `bytes()` always has everything. The price is a rule that one has to know once: who takes files asks for `bytes()`.

**The header decides whether a body has to be a text.** Until now, everything that was no UTF-8 got a 400, so no service had to think about it. This stays for what says that it is a text. If that were dropped,
a broken JSON would arrive as an empty body, and the error would be about something else.

**Requests and responses are only made by functions.** Their Bytes are a private field, so `http.Response { ... }` does not work any more. With an open field, there would be two bodies to
set, and nobody would know which one counts.

**A text from a database is no Bytes.** An image that somebody has stored as base64 or as hexadecimal digits would arrive as these digits, and the browser would show nothing. An error says what it is on the first
day, and `to_bytes()` is there for whoever wants the text.

**Bytes go to PostgreSQL as they are, and come back as hexadecimal digits.** Answers are texts for all other types, and one form for all of them is simpler. For an image of 1 MB, it is 2 MB over a connection that is
usually within one house. If that is ever too slow, answers can have the other form too.

**The size of an Array comes before everything else.** A type has to be known before a constant can be calculated, and a constant can have a type with a size in it. So sizes are calculated first, of
whole numbers and of constants made of such numbers only. `const LOOPS = TILES.len()` cannot be the size of another Array, and the error says why. In return, there is no order that anybody has to know.

**No function works with arrays of any size.** `fn sum<N>(items: Array<Int, N>)` would be a second kind of type parameter, with rules of its own for `N + 1`. A function that does not care about the
size takes a List, and `to_list()` makes one.

**A position that is known is checked by the compiler, and all others while running.** `line[80]` cannot be meant. For `line[i]`, the compiler could follow the numbers and sometimes be sure, but then
a small change elsewhere would make an error appear here. Natively, the C compiler leaves out the check where it sees that nothing can go wrong, as in most loops.

**An Array is copied only when it changes.** It counts as copied when it is used, like an Int, so nobody has to think about owners. But a screen of 2,000 characters that is passed on would cost 2,000
steps each time. So it is shared, like a List in the VM, and the first change makes the copy. The price is a look at a counter for each change.

**An Array has no form in JSON.** Reading one would fail whenever the number of elements is another one, and whoever writes the other side would have to know that number. A List says what JSON has:
any number.

**A gap in a `Layout` is an error.** In C, it holds whatever was in the memory before, so secrets have leaked that way, and two structs that are the same can have other bytes. Most people do not know
that there is a gap. Now they see it, and the field that they add has a value.

**There is no way to say that a struct has no gaps.** C calls this `packed`, and some file formats need it: a UInt32 that starts at an odd place. Arrays of UInt8 can hold such a number, and a method
can put it together. If many formats turn out to need this, it can come later.

**Bool and enums cannot be in a `Layout`.** A byte that comes from a file can be 7. As a Bool, that would be neither true nor false, and as an enum it would be no variant. A `match` in a method says what
happens with the others, where somebody has to think about it.

**A number is read directly from the Bytes.** At first, a function of the runtime put all numbers into a List, and the program took them from there. Each step could stop the program as far as the C
compiler knew. For a test with about a hundred such calls in one function, it had not finished after five minutes. Now the program looks once whether all of it is there, and after that nothing can go
wrong. This is also faster, as it only copies.

**Not a copy of a header, but only what the program uses.** Reading headers would need a C compiler inside of `cns`, as they are full of macros. And what comes out of them would not say what matters
here: whether a pointer can be nothing, and who frees it. Somebody has to read the description of the library anyway. The game needs 17 functions of the 1,270 that SDL has.

**All names in the C that `cns` writes start with `cns_`.** At first, a constant was called `c0` there. Then a random test declared a C function with this name. The linker found the constant first, and the program jumped into the
middle of a number. Such a name is not likely, but nobody would ever have found out why. So the names are apart, and `cns_` is an error in a declaration.

**A call to C is no value.** `let f = sin` is an error, although functions of the language can be values. The effect would count for whoever names it, but `unsafe` stands at a call. A function around
it is one line, and says in which place somebody has looked at the types.

**An error in a function that C calls ends the program, also in a server.** Otherwise a request ends alone, and its stack is taken apart. But there are frames of C in it, and nobody knows what they were about to do: free
something, or open a lock again. It would be possible for most libraries, and would harm the others without a word.

**In the VM, raw memory is simulated and checked.** It could have been left out there, as calls to C are. But then nobody could test an allocator or a driver with `cns test`, and natively most mistakes with memory
stay hidden until something else goes wrong. It costs nothing natively: there, a `read` is one instruction of the processor, after a check that the address can exist. Each address in the VM is used only once, so what was freed is always noticed.

**Reading and writing raw memory always happens.** C has `volatile` for that, and who forgets it has a driver that works until the compiler gets better. In other programs, raw memory is rare, and the large areas have `copy` and `fill`.

**A Pointer is never 0.** An Option says where there can be nothing, as everywhere else. And a kernel can do without the first byte of the memory.

**`Layout` can be asked for by a type parameter.** Without that, everybody would write a buffer again for each type.

**In the VM, the device is a task of the program.** It could have been a function that `cns test` knows, or a file that says when which key comes. But a device remembers things, such as what nobody has read yet, and a test
wants to say what it does. As a task, it needs no rules of its own, and the seed also decides when it has its turn. That is the moment of the interrupt.

**An error is shown by the program itself, if it shows its own texts.** Most computers have no serial port that somebody looks at, and a kernel that stands still says nothing. The function gets the report after it has gone to
the serial port, and if it fails, that is all. So it cannot hide an error.

**`print` changes for the whole program, and not for a task or a file.** A package does not know that there is a screen, and its texts would otherwise be missing there.

**The tutorial has a comment in front of each block of code.** Readers do not see it. It says whether the block is a file, a change or a command, so a test can follow the tutorial as
they do, and compare each output. Without that, the first change of a message or a function would make it wrong, and those who notice are the ones who know the language least.

**Its two mistakes are ones that people make by themselves.** Looking first and then writing is what everybody does by hand, and an answer that gets lost is easy to forget. The first one shows
with any seed, as both requests come at the same moment, and the second one with one in forty. So readers see both: how a mistake is found, and why one try is not enough.

**The name is cns-lang, and Common Sense in full.** It started as Common Sense only. But that is an everyday phrase, so a search finds everything else first. `cns-lang` is easy to find,
and has the command `cns` and the ending `.cns` in it. Without the hyphen, it would read as slang.

**Only what goes to another task is counted with the slow instructions.** Several cores can count at the same moment, and that takes up to 4 times as long if it is done for everything. A program without tasks has not become slower
at all. The price is that sending something means looking at all that is in it, once.

**The compiler finds out who only looks at a value.** In Rust, that is written in the program, as `&`, and then it is certain that nothing is counted. Here, nobody has to know about it, and nobody can get it wrong. The price
is that it is not visible: if a value is needed after a change, it is counted, and the program says nothing about that.

**A thread has the lock while it changes from one task to another.** Whoever goes on gives it back. So no other thread can go on with a task before it has really stopped where it was, which is where such
schedulers often go wrong. It also means that nothing has to be said about the order in which single places in memory are written.

**The first task moves between the cores too,** unless it can get to C. If it stayed on the first one, each result that it waits for would have to wake that thread, which takes longer than most small tasks.

**Only one thread is woken at a time.** If there is still more to do when it comes, it wakes the next one. Waking all at once made tiny tasks 30% slower, as most of them came too late to get anything.

**Files can be read together, but are changed alone.** One lock for all of them is simple, and nobody sees half of a file. If two tasks write two files, one of them waits, which only matters for programs that write all the time.

**A thread that has nothing to do listens, and not one that does only that.** A thread of its own for what comes from outside would have to wake another one for each request, which takes longer than a small answer.

**The network has several threads, but the first one accepts everybody.** The system could also divide new connections among them (`SO_REUSEPORT`). But it does so by chance, so one thread can get most of them, and those that wait
are lost when one listener ends. Another program could also take the same port without an error. With one that accepts, there is also only one that decides who has to go if there are too many, and only one that gets Ctrl-C.

**A thread for the network gets 64 connections before the next one gets any,** and there are half as many as cores. One thread is faster with few connections than several, as it does more each time that it wakes. My first version had one for each core, with 16 connections. A service that calculates
a lot answered 8% fewer requests with that, as these threads took the cores from its tasks without having much to do. A thread could also only get help once it is busy. But then connections would have to move from one to another, and the simple rule does nearly as well.

**What a Float can do comes from our own library, and not from the system.** Each system has a `sin` of its own, and some differ in the last digit. Then the same game would go another way on a phone than on a PC, and a
test that passes here could fail there. So `sin`, `exp` and the others are the same code everywhere, also in the VM and for constants. Natively, `sin` and `atan2` take as long as those of Linux, `exp` twice as long,
and `pow` four times, 73 ns instead of 20.

**`sin` and the others are methods, as in `x.sin()`.** So no program loses a name such as `min` or `floor`, and `cns` can list all that a Float can do. Who writes `sin(x)` or `Math.sin(x)` is told how it is written here.

**Vectors are structs in a hidden part of the standard library.** The compiler only knows their names, and which function an operator stands for. So the VM, native programs, JSON and the check for ownership had nothing to
learn. Natively, they take as long as the same calculation with a variable for each number, and as long as in C. A program that does not use them has nothing of them.

**A program can have a `Vector3` of its own.** Many have one already, and nobody should have to rename it after an update. It counts in its own file, and messages call the built-in one `vectors.Vector3` there.

**`a * b` with two vectors multiplies each number with the one at the same place,** as all other operators do, and as Godot and graphics cards have it. The products that one finds in books are `dot` and `cross`. In a `*`,
nobody could see which one is meant.

**A script for Godot has a node, and is none.** In other languages for Godot, a player is a CharacterBody3D with more in it. Here, a struct cannot belong to another one, and we did not want that only for games. So a script keeps its node in a
field, and the parameter of `new` says which class it has. One writes `self.node` a little more often, and sees what belongs to Godot.

**All functions of Godot come from its own list.** Nobody writes them down by hand, so none has a wrong type, and a new version of Godot needs no work. A function that gets something that `cns` cannot pass on yet is an error that says what it is. Nothing is left
out without a word.

**What can be missing in Godot is an Option, also where it never is in practice.** Godot's list only says for some functions that there is always an answer. For `get_tree`, it does not, as a node outside of the world has no tree. So a program has to say what happens then.

**A call in the middle waits only if somebody changes fields.** With `mut self`, a function has the fields for itself until it ends, as everywhere in the language. Godot can call the same script again before that. Two that only read can run inside of each other, and
all others wait. For a value that Godot needs at once, waiting is not possible. This is an error, as any value that we give could be wrong.

**An error ends a script for good.** It could get the next picture again, and maybe work. But an error in the middle of a change leaves fields that do not fit together, and then the next error says nothing about the first one. So only the first one is shown, once, and not 60 times in a second.

**A wrong use from outside stops nothing.** If a scene or a script in another language gives a field a number that does not fit, our program has done nothing wrong. So Godot shows R0042, the field stays as it was, and the script goes on.

**The library shows Godot only one function.** On Linux and Android, everything else in it is hidden, and on macOS, each library looks into itself first. So two libraries by `cns` can be in the same game, such as one for the game and one that somebody else has made, and never mix up what they have with the same name.

## Next, in order

The [roadmap](roadmap.md) has the goals and the order. The first step for [native programs](native.md) showed that they
are fast enough. [Databases](databases.md#steps) with SQLite are done as well, and `examples/stock` keeps its data in one. So version
0.2 is done. So is 0.3, the other steps for native programs, on Linux with processors by Intel, AMD and ARM. macOS is still to be tried. Next is
0.4. Its first part is done: PostgreSQL and MySQL, simulated runs with both, and `--faults` for all databases. Next is everything around
the language. The licence is there, and so are tests for each change and `cns` to download. Both still have to show on GitHub that they work, and macOS is to be tried
there. The commands for each day are done too: `cns new`, `cns test` and `cns fmt`. So is an extension for VS Code, which is on the
Marketplace. Queries are checked against the tables when compiling, for PostgreSQL and MySQL with a server for tests. Three programs of 500 to 700 lines
are in `examples`. They found a bug, and what is missing in the language. The five steps for [what they need most](programs.md) are done: arguments, exit codes, input and new
folders, errors of another type, more ways to choose, more for Lists, and small structs. The [tutorial](tutorial.md) is written, and people have to
try it. 0.5 has started with constants, as the size of an array will be one, with functions as values, and with small numbers, `Float32` and
operations on bits. `Bytes` came next, for files, HTTP and databases, and then arrays, and structs whose layout in memory is fixed. Now native
programs can call C, and `examples/blocks` is a small game in a window. Raw memory is there too, and the VM checks each access to it. Programs without a system start
in QEMU, and `examples/tiny` is a small kernel. With that, 0.5 is done. 0.6 has started with [several cores](cores.md#steps), which is done as well.
