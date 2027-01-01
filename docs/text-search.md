# Searching in texts with SQLite

*Status: approved on 2027-01-01. Nothing of it is built yet. The [steps](#steps) say what comes when.*

With `like '%bill%'`, SQLite reads every text from its beginning to its end. An index for texts knows which word is in which row. SQLite has one, FTS5, and `cns` already contains it. But making such a table is an error today. This document allows it, and adds three functions
for the mistakes that nearly everybody makes with it. It is a part of version 0.9 of the [roadmap](roadmap.md#09-real-programs-rely-on-it).

## Example

```
import std/sql

struct Hit: sql.Row {
    id: Int
    subject: String
}

fn tables() -> List<Sql> {
    var steps = [
        sql"create table mails (id integer primary key, subject text not null, body text not null) strict",
    ]
    steps.add(sql.text_index("words", "mails", "id", ["subject", "body"]))
    return steps
}

fn find(db: sql.Database, typed: String) -> Result<List<Hit>, sql.Error> {
    return db.all(sql"
        select mails.id, mails.subject from words join mails on mails.id = words.rowid
        where words match ${sql.words(typed)} order by words.rowid desc limit 50
    ")
}
```

Nothing else changes. Queries that add, change or remove mails stay as they are, and the index follows them.

## What it does

**All of FTS5 can be used,** with `sql"..."` as for any other table: `match`, `highlight`, `snippet`, `bm25`, `order by rank`, and its other kinds of words. [Its own documentation](https://www.sqlite.org/fts5.html) describes them.

| Function | What it gives |
|---|---|
| `sql.text_index(name, table, id, columns)` | a `List<Sql>` with the steps for an index of these columns. `id` is the `integer primary key` of the table |
| `sql.words(text)` | a String for `match` that finds the rows with all words in `text` |
| `sql.words_so_far(text)` | the same while somebody is still typing: `inv` finds `invoice` |

### What people type

What is behind `match` is a small language. So with `match ${typed}`, the text that somebody typed is read as a program, although it is a value:

| Typed | `match ${typed}` | `match ${sql.words(typed)}` |
|---|---|---|
| `e-mail` | error: no such column: mail | finds `e-mail` |
| `it's` | error: syntax error near "'" | finds `it's` |
| `anna@example.com` | error: syntax error near "@" | finds the address |
| `10:30` | error: no such column: 10 | finds `10:30` |
| `invoice -due` | error: no such column: due | finds both words |
| nothing | error: syntax error near "" | finds nothing |

`sql.words` puts each word in quotation marks. Large and small letters are the same, and so are `cafe` and `café`. Only the first 16 words count, and the first 200 characters, see [below](#choices).

### An index that follows its table

`sql.text_index` gives five steps: the index, three triggers for rows that are added, changed or removed, and one that reads the rows that are already there. So it can also come with a later version of a program.

- The index does not keep the texts again. It takes them from the table.
- It changes in the same transaction. After a crash, both are as they were before, or both are new.
- **`insert or replace` is an error for such a table,** where the compiler can [check the query](#checked-queries). SQLite removes the old row without calling the trigger, so its words would stay in the index. `insert into ... on conflict (id) do update set ...` does the same and is right.
- Whoever wants something else writes the steps by hand, for example with `tokenize='trigram'` for languages without spaces between words.

If an index does not fit its table any more, such as after a wrong trigger of one's own, SQLite gives wrong rows, or says `database disk image is malformed`. Nothing is lost then, as the texts are in the table. So the error says this instead:

```
an index for texts does not fit its table any more; if it is called `words`, `insert into words (words) values ('rebuild')` makes it anew
```

## What it does not do

- **Know a language.** `bill` does not find `bills`, other than with `words_so_far`. `email` does not find `e-mail`, and nobody corrects a wrong letter.
- **Find a part of a word.** `voice` does not find `invoice`. An index with `trigram` does.
- **Forget what was deleted.** A search does not find it any more, but its words can stay in the file for a while, as the [text itself](backups.md#what-it-does-not-do) can.
- **Work with a server.** PostgreSQL and MySQL have their own search, and can already take what somebody typed: `websearch_to_tsquery('simple', ${typed})`, and `match (body) against (${typed})`.

## Checked queries

The compiler [carries out the steps](queries.md#which-tables), so it knows the index and its columns. It finds wrong names there, as in any other table, and the `insert or replace`:

```
$ cns check mail.cns
[E0801] Error: this query does not work: after it, the index `words` does not fit its table any more
    ╭─[ mail.cns:24:19 ]
 24 │     return db.run(sql"replace into mails (id, subject, body) values (${id}, ${subject}, ${body})")
    │                   ────────────────────────────────────────┬───────────────────────────────────────
    │                                                           ╰── `replace` removes a row without telling the index
────╯
1 error
```

Some mistakes only show when the query runs:

- The columns of an index have no type. So a field that is an Int is no mistake for the compiler. This does not matter if the fields come from the table, as in the example.
- A wrong search that is written in the query, such as `match 'e-mail'`.
- `match ${typed}` without `sql.words`. The compiler cannot know whether the program wants the language of FTS5 there.

## Simulated runs

An index has nothing that depends on chance or on the time. 100 runs with `--faults` gave the same output twice. The functions have no [effects](effects.md), and a query has `sql`, as always.

## Choices

I tried this with a copy of `cns` in which these tables are allowed, and measured with the SQLite of Python, which has the same version. There were 50,000 made-up mails with 185 words each on average, 82 MB in all, on a laptop.

**An index next to the table, and not one with its own texts.** It is the one that needs triggers, so it is also the one where mistakes happen. But the other one needs them as well as soon as there is a table, and is much larger:

| | Size |
|---|---|
| Only the table | 103 MB |
| With an index next to it | 153 MB |
| With an index that has its own texts | 256 MB |
| With `trigram`, next to the table | 373 MB |

**A function for the steps.** The three triggers are easy to get wrong: each has to give the old texts to the index exactly as they were. With a plain `delete from words` in the trigger for removed rows, which looks right, a search for such a word can be an error afterwards. Nothing else notices it, not even
`pragma integrity_check`, and so not the check of a [copy](backups.md) either.

**What the function gives never changes.** `open` refuses a step that is different from the one that ran. So if it should give other steps some day, it gets another name.

**Not making `insert or replace` right.** SQLite would call the trigger with `pragma recursive_triggers`. But then a common trigger that notes the time of each change calls itself, and ends with `triggers nested too deep`.

**At most 16 words and 200 characters.** A search with 100,000 words took 55 s, and one with 1,000 characters still 14 s: the same common word again and again, with `order by rank`. Whoever can use the search of a service could stop it with that. Leaving out words that are there twice
is not enough, as `bill.` and `bill,` are the same for the index. With both limits, the worst that I could think of took 0.7 s. A longer search can find more than it should, as the words at its end do not count.

**The newest first in the example, and not the best.** For `order by rank`, SQLite has to look at every row with the word:

| The word is in | The best 50 | The newest 50 | The newest 50 with `like` |
|---|---|---|---|
| 49,128 mails | 57 ms | 0.3 ms | 0.1 ms |
| 7,963 mails | 11 ms | 0.3 ms | 0.7 ms |
| 136 mails | 0.3 ms | 0.1 ms | 48 ms |
| none | | less than 1 ms | 700 ms |

`like` is only fast for words that are everywhere. While somebody types, one or two letters take 0.07 to 0.3 s, and three 0.4 to 3 ms. So a program should wait for the third one.

**It costs little when something changes.** Adding a mail takes about 0.2 ms more if there are 100 in a transaction. One at a time, it took 4 to 5 ms instead of 3.5, nearly all of it for the disk.

## In the compiler and the VM

- FTS5 itself asks `pragma data_version`, to see whether another connection has changed something. `cns` refuses this, like every `pragma` that is not in its list, and that is the whole reason for today's error. It only looks at something, so it goes into the list.
- With that, the steps, the queries and the check of the compiler worked. In a real run, three tasks searched in a file while another one added 300 rows, and none of them missed a row.
- The three functions are written in Common Sense, in `std/sql`. They put the names into quotation marks, so a column can be called `order`.
- **For `insert or replace`, the compiler compares.** FTS5 can say whether an index fits its table. When the compiler [tries a query out](queries.md#in-the-compiler), it asks before and after. In my try, this found `insert or replace` and `replace`, and had nothing against seven other queries
  that change something. It did not find `update or replace`, as the made-up rows did not meet.
- This only counts for an index that its triggers keep right when a made-up row is added, changed and removed. Otherwise, the program may do it by hand, in two queries of one transaction, and an error would be a wrong alarm. I have not tried this part.
- Errors of an index have their own code in SQLite, `SQLITE_CORRUPT_VTAB`. So they can be told apart from a table that is damaged. SQLite does not say which index it is.
- The check of a [copy](backups.md) also looks at the index. For these 50,000 mails, it takes 1.2 s instead of 0.1 s.
- Making an index for 50,000 mails that are already there took 16 s, 6 s of it for calculating. The program only gets its database after that. So the first start of a new version can take a while.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. The tables of FTS5, `sql.words`, `sql.words_so_far`, and the error that says what to do. In the VM and in native programs. *Test:* random texts with all kinds of characters. `match ${sql.words(text)}` is never an error, and finds the same rows as a search that is written in Common Sense.
   No text takes longer than 1 s in the database from above.
2. `sql.text_index`. *Test:* random changes of a table, with transactions that are undone, and programs that are killed. The index always fits its table, also in a [copy](backups.md) of the database. An index that comes with a later version finds the rows from before.
3. `insert or replace` as an error. *Test:* random queries that change something, and random triggers. What is rejected leaves an index that does not fit, with some rows. All programs in this project still compile.

Left for later: languages with their own rules for words, search texts with `or` and `"two words"` for the people who use a program, and really erasing what was deleted.
