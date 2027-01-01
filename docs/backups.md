# Copies of a SQLite database

*Status: approved on 2027-01-01. Nothing of it is built yet. The [steps](#steps) say what comes when.*

A service keeps its data in `shop.db`. For a backup, somebody has to copy it while the service goes on. Today, a program cannot do that, and a copy of the file alone can be
[without the last changes](language.md#databases-in-real-runs). This document adds one function. It is a part of version 0.9 of the [roadmap](roadmap.md#09-real-programs-rely-on-it).

## Example

```
fn keep_copies(db: sql.Database) {
    while true {
        match db.copy_to("backup/shop.db") {
            Ok(size) => print("the copy has ${size} bytes")
            Err(error) => print("there is no new copy: ${error}")
        }
        sleep(Duration.hours(1))
    }
}
```

`spawn keep_copies(db)` next to `http.serve` is all that a service needs.

## What it does

`db.copy_to(path)` gives a `Result<Int, sql.Error>` with the size of the copy in bytes.

- **The copy is the database as it was at one moment.** Everything that got an `Ok` before the call is in it, and nothing by half. What changes in the meantime is not.
- **The others go on.** Reading and changing do not wait for the copy. But it needs the same disk, so they can take longer.
- **An `Ok` means that it is on the disk, whole, and checked.** Until then, a file with this name stays as it was. So a program that is killed, a full disk or a damaged original never cost the last good copy. There has to be room for both.
- The copy can be used like any other database, by `sql.open` and by other programs. It is one file, without a log next to it. It has the same access rights as the original.
- If the task is stopped, so is the copying.
- Two copies of the same database are made one after the other.
- It also works with `sql.memory`. For a database on a server it is an error, which names `pg_dump` or `mysqldump`.

These give an error, and change nothing:

| `path` is | Because |
|---|---|
| a database that the program has open | it would be replaced under its feet |
| next to a log, such as `shop.db-wal` | the log belongs to what was there before, see [below](#bringing-it-back) |
| in a folder that is not there | as for a [file](language.md#files) |

**A copy on the same disk is no backup yet.** Another program has to take it to another computer, such as `rsync` or `restic`. As a copy only gets its name when it is done, they never see half of one.

### Bringing it back

It is the same in the other direction, while nobody uses `shop.db`:

```
fn bring_back() -> Result<Int, sql.Error> {
    let copy = sql.open("backup/shop.db", tables())?
    return copy.copy_to("shop.db")
}
```

If the service was killed, its log `shop.db-wal` is still there. **With the copy next to an old log, SQLite puts the changes from the log into it, and destroys it.** That happened in 20 of 20 tries. So `copy_to` refuses, and says that `shop.db-wal` and
`shop.db-shm` have to go first. Whoever uses `cp` instead has to think of that.

## What it does not do

- **Find every mistake.** The check sees whether the parts of the file fit together, but SQLite does not know what was in them. Data that has to be right, such as a mail, needs a checksum of its own.
- **Forget what was deleted.** SQLite only marks it as free, so it can still be in the file, and then also in the copy.
- **Copy only what is new.** Each copy reads and writes everything. For a database of some GB, every few minutes is too often.
- Decide when to make a copy, and how many to keep. A loop and a date in the name do that.

## Effects

`copy_to` has `sql` and `fs`. So a package that is given a database and only has `allow = ["sql"]` cannot put a copy of it somewhere.

## Simulated runs

The copy stays in the temporary folder, as everything that a program writes. It takes a millisecond, and the same run can open it. So a test can bring back a copy and look at what is there.

With `--faults`, it goes wrong as often as other calls. Either nothing has happened, or the copy is there and the answer gets lost.

## Choices

I tried all of this on a laptop, with the SQLite of Python, which has the same version as the one in `cns`. Another program changed the database all the time and waited for the disk each time.

**SQLite's own function for backups, and not `vacuum into`.** The second one makes a smaller file, and is a single query. But:

| | Backup | `vacuum into` |
|---|---|---|
| A page of the original is destroyed, 200 times: the copy passes the check, and is wrong | 24 | 72 |
| Of 4,015 pages of the copy, those that differ after one more mail | 12 | 15 |
| The same after deleting one of the first mails | 4 | 3,525 |
| What was deleted is in the copy | yes | no |

`vacuum into` only takes what it needs, and builds a new file around it. So it hides damage that a check would have found. And as everything moves, a program that only sends what has changed would have to send nearly all of it.

**In pieces, but in one transaction.** SQLite can copy 1,000 pages at a time, so that it can be stopped in between. If somebody else changes something meanwhile, it starts again from the beginning. With 1 GB, it was not done after 40 seconds.
With a transaction around it that only reads, it never started again.

| | Copying | Changes before, half of them in | Changes meanwhile | The longest |
|---|---|---|---|---|
| 100 MB | 1.3 s | 11 ms | 8 ms | 0.2 s |
| 1 GB | 71 s | 15 ms | 30 ms | 10 s |

The last line is about the disk, which is slow and nearly full. In one piece, 1 GB took 29 s, and the longest change 1 s. These times differ a lot from one try to the next.

**Every copy is checked before it gets its name,** and nothing turns that off. Otherwise, the first copy of a damaged database would replace the last good one. This can take longer than the copying: from 46 to 84 s for 1 GB, and 0.1 s for 100 MB, which were still in memory. Nobody else waits for it.

**No function of its own for bringing it back.** `copy_to` does that already, and refuses where it is dangerous.

**No log that is sent somewhere all the time.** With that, one would lose seconds instead of an hour, also with large databases. It is a much larger step. If a service needs it, it gets its own design.

## In the compiler and the VM

- Copying has its own thread and its own connection while it lasts. The one that changes the database goes on.
- The log cannot start again at its beginning as long as somebody reads. Usually, changes wait for that [once it has 64 MB](databases.md#in-the-compiler-and-the-vm). While a copy is made, they do not, and the log is emptied afterwards. In the try with 1 GB, it had 55 MB.
- The copy is made as `shop.db.part`, with the rights of the original from the start. Then come `pragma integrity_check`, a sync, the new name, and a sync of the folder. What is left of it after a crash is replaced the next time.
- The copy says in its first bytes that it wants a log. That is taken out, so other programs can also open it where they may not write.
- `rusqlite` has the function behind its feature `backup`. No other crate is needed.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. `copy_to` in simulated and in real runs, in the VM and in native programs. *Test:* the program is killed at random moments while it makes copies and others change the database. There is always a whole copy, the old one or the new one, and after an `Ok` it is the new one. All that
   got an `Ok` before is in it. With a stand-in for the disk, this also holds if the power fails. A full disk, a damaged page and a task that is stopped leave the old copy as it was. Changes do not wait for a copy of 1 GB, other than for the disk.
2. `--faults`, and bringing it back. *Test:* a program that thinks a copy is there after an error is found. A copy next to an old log is refused, and without the log, it is the same as the original was.

Left for later: making a file smaller after much was deleted, overwriting what was deleted, and sending the log somewhere.
