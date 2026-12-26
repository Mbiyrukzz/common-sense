# Common Sense in an editor

*Status: implemented. How to install it is in [its own readme](../editors/vscode/README.md).*

Without an extension, mistakes only appear when somebody runs `cns check` in a terminal. This document says what the one for VS Code does, and how. [Choices](#choices) gives the reasons.

## What it does

- **Colours**, also for the SQL in `sql"..."`, the code in `${...}`, and Common Sense in Markdown files.
- **Mistakes while typing.** They have the same code, message and help as in `cns check`, and are underlined where they are. Other places that explain a mistake can be
  opened with a click. It is about the whole project: if a function gets another parameter, the files that call it turn red too, also closed ones.
- **Formatting** as with `cns fmt`, whenever a file is saved.
- **"Run test"** above each test, which runs `cns test` for it in the terminal below.
- Small things that every language has: brackets close by themselves, the next line starts in the right column, and Ctrl+/ makes a comment.

What counts is the text in the editor, also if it is not saved yet. A file outside of a project is checked alone, as with `cns check hello.cns`. A mistake in
`common.toml` is shown there, once that file is saved.

## How it works

There are two parts:

| Part | Where | Does |
|---|---|---|
| `cns lsp` | in `cns` | finds mistakes, formats, and says where tests are |
| the extension | `editors/vscode` | has the colours, starts `cns lsp`, and runs tests |

`cns lsp` speaks the Language Server Protocol over its input and output. Most editors know this, so others such as Neovim, Zed and Helix can use it as well.
Nobody has to start it by hand.

- After a pause of 0.2 seconds in typing, it checks the project again from the start. This takes about 0.1 seconds for 3,000 lines.
- If there is something newer by then, the result is thrown away.
- It never writes a file, and opens no connection. A test runs in the terminal, with `cns test`.
- To [check queries](queries.md), it runs the functions that make the steps for a database, and carries out these steps in memory. Such a function can only calculate: if it or
  anything that it calls has an effect, it does not run. SQLite cannot open or write any file, and can use at most 128 MB. Both have a limit for how much they can do. So a project from
  somebody else can keep the computer busy for a while, but cannot do anything else before you run it.
- If the parser finds a mistake in one file, those in the types of others are hidden until it is gone, as in `cns check`.
- It ends with the editor.

The extension looks for `cns` where the terminal does, or at the path in the setting `commonSense.path`. If there is none, the colours still work, and a message says where to
get it. A project cannot change this setting. Otherwise, a project from somebody else could start any program as soon as it is opened.

## What this does not do

- Suggestions while typing, jumping to a definition, showing types, and renaming come later. `cns lsp` is where they will be.
- There is no `cns` for Windows yet, so there are only colours.
- The extension does not contain `cns`, and does not download it.

## Choices

**A part of `cns`, and not a second program.** It is always the same version as what runs the program. An editor and a terminal that say different things about the same code
would be worse than no editor.

**From the start each time.** Checking only what has changed is fast for very large projects, but it is easy to get wrong, and then shows mistakes that are not there. Up to
10,000 lines, nobody can see the difference.

**Colours do not come from `cns lsp`.** VS Code needs a file with patterns for them. They are there at once, and also without `cns`. But patterns can disagree with the
compiler, so a test compares them for each word in each program of this project. The patterns started with those
in the extension for Tylix, which has colours for `.cns` files too. Both call the language `cns`, so they can be installed together.

**The library by Microsoft for the extension's side of the protocol.** All large extensions use it. Our own code would be smaller, but would have to deal with each change in the
protocol and in VS Code.

**A file to install, and the same one for the Marketplace.** A `.vsix` comes with each release. The owner uploads it to the Marketplace of VS Code by hand, under the publisher
`tylix`, which has the extension for Tylix there already. The publisher is a part of the extension's name forever.

**Formatting without being asked.** The form of a file is then never a topic. VS Code has a setting for each language, with which anybody can turn it off.

## Steps

Each is finished with its tests and its part of the documents before the next one starts. All are *done.*

1. Colours, brackets and comments. *Test:* in each program of this project, each word has the colour that fits what the compiler takes it for.
2. `cns lsp` with mistakes. *Test:* a test plays the editor, and makes random changes to random programs, such as cutting them off in the middle of a word. In the end, the mistakes are
   the same as from `cns check`. It never crashes, and typing fast does not make it slower and slower.
3. Formatting, and "Run test". *Test:* the same as with `cns fmt` and `cns test`, also for a file with a mistake.
4. The extension starts all this, and becomes a file `.vsix` that is a part of each release. *Test:* a real VS Code opens `examples/stock`, shows a mistake, and loses it again
   when it is corrected.
