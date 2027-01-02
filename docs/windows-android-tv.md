# Windows, Android and TVs

*Status: approved. The [steps](#steps) say what is implemented.*

`cns` can already [build for another system](other-systems.md), as long as that is Linux or macOS. Version 0.6 of the [roadmap](roadmap.md#06-more-systems-and-all-cores) wants more: the game in `examples/blocks` runs on Windows, a phone and a TV,
from the same source.

This document says what one gets there, how it works, and in which order to build it. The parts that could fail were [tried out](#what-i-tried) first, with small programs that do not belong to `cns`. [Choices](#choices) gives the reasons.

## For whoever writes programs

```
$ cns build --native --for windows-x86_64
wrote blocks.exe
wrote SDL3.dll
$ cns build --native --for android-arm64
wrote blocks.apk
$ cns build --native --for web
wrote blocks-web/index.html
```

| `--for` | Makes | Runs on |
|---|---|---|
| `windows-x86_64` | a program | Windows 10 and later, with a processor by Intel or AMD |
| `android-arm64` | an app | phones, tablets and TVs with Android 10 or later and a system of 64 bits |
| `web` | a folder with a page | browsers, and TVs that only run web apps: those by Samsung since 2020, and maybe those by LG |

- **It only needs Zig,** as for the other systems. That is one download of 57 MB. There is nothing to install by Microsoft or Google, and no Java.
- **The source does not change,** and a program does the same there as here. What a browser does not have is [below](#what-is-not-there).
- **`cns test` and `cns run` stay as they are.** They are for this computer.

### Programs and apps

An app has a name, an icon and a window. A few lines in `common.toml` make one out of a program:

```
[app]
title = "Blocks"
id = "org.example.blocks"
icon = "icon.png"
```

| | Without `[app]` | With it |
|---|---|---|
| Windows | a program for the console, as on Linux | It has the icon and opens no console. If an error ends it, a small window says so |
| Android | a program that `adb shell` can start, for trying things out | an app that one can install |
| `web` | a page with what the program prints | a page for its window, and what TVs by Samsung and LG have to know about an app |

On Linux and macOS, `[app]` changes nothing. What an app prints is in the log of Android, or in the console of the browser. In a browser, an error is on the page as well, as a TV has no console.

On Android, an app has to ask for what it may do. `cns` knows from the [effects](effects.md) whether a program uses the network, so nobody has to write that down.

### Libraries in C

`--libraries` names a folder with them, [as before](other-systems.md#libraries-in-c). But [SDL](https://www.libsdl.org) comes with `cns` for these three, as none of them has packages from which one could take it. A game needs nothing else.

For `web`, a library is a file in JavaScript. For `extern "SDL3"`, this is `SDL3.js`, with functions that have the same names as in C. The one that comes with `cns` has what a game such as ours needs: a window, keys, touches, coloured
boxes and letters. Whoever needs more can add it, or write such a file for another library.

### Keys, touches and remote controls

A phone has no keys, and a TV only has a few. SDL reports all of them, but only the game knows what they should do. So this comes into `examples/blocks`:

| | |
|---|---|
| A finger | A tap turns the piece. To the side moves it, down makes it faster, and a quick swipe down drops it |
| The remote control | The arrows do the same as on a keyboard, and OK drops the piece |
| The Back key of a phone or a TV | ends the game |

### Passing it on

- **Windows:** both files together, for example in a zip file. Windows warns about programs by authors that it does not know.
- **Android:** whoever gets the `.apk` file can tap on it, and has to allow that once. Google has begun to ask for more: [authors have to register](https://developer.android.com/developer-verification), also for apps that are not in its shop. That is
  so in four countries since September 2026, and will be everywhere in 2027. Putting an app on one's own phone with `adb` stays possible without that.
- **Web:** the folder can go to any place for websites, or be opened from the disk. So one can try a game with a link, also on a phone.
- **TVs by Samsung and LG:** both have tools that put such a folder on one's own TV, and both ask for an account.

The shops are not a part of this. Google's wants another kind of file, and all of them check what they take.

### What is not there

- **In a browser, there are no files, no databases and no HTTP.** The effects of a program say whether it uses them. So `--for web` can say so when it builds the program, and where that is. Requests to a server could come later, as browsers can do that.
- **Tasks in a browser take turns on one core,** as with `cns run`. In a program that starts tasks, the page also has a turn, after 8 ms at most. If a program without tasks calculates for a second, the page stands still for a second.
- **Files that belong to a program,** such as pictures and sounds. On Linux, they are next to it. On a phone or in a browser, there is no such place. This needs a way of its own, for all systems.
- **Android with 32 bits,** which some TVs still have.
- **Sound in a browser,** until somebody adds it to `SDL3.js`.

Nobody types into a page, so `Input.line()` gives `None` there, as in a test. `Env.args()` has what comes after the `?` in its address.

## How it works

The C that `cns` writes stays the same for all systems, except in functions that can [wait in a browser](#web), and Zig compiles it. Our library is one more file for each system in the folder `systems`. What is new is different for each of the three.

### Web

[WebAssembly](https://webassembly.org) is code for a processor that only exists in browsers. All of the program is in one file of the page, as text. So the page does not have to load anything, and also works from the disk, which is how TVs start an app.

**A program must not wait there.** As long as it runs, the page stands still. So it has to return, and the page calls it again later. On other systems, a task that waits stays on its stack, and another one goes on with its own. But in a browser,
nobody can change from one stack to another.

Only few functions can wait, and the compiler knows which. In the game, these are 3 of 55. They get a second way out, and a second way in:

```c
back14:;
    if (cns_sleep(cns_me, v31)) { point = 14; goto leaves; }    // puts the variables away, and returns
```

Each of them puts its variables into a list that belongs to the task, and returns, until nothing is left on the stack. When the time has come, the first one is called again. Each takes its variables back, jumps to where it was, and calls the
next one. For the program, it looks as if it had only waited.

So a task needs no stack there. If it is stopped, it comes back in the same way, and then frees what it holds as everywhere else. On other systems, nothing of this is in a program.

If a program starts tasks, they take turns [as everywhere](tasks.md), so each loop counts its rounds. A function that is in the middle of a loop then returns in the same way, and that is how the page has its turn too. Programs without tasks have nothing of this in their loops,
so they are faster, but the page has to wait for them.

**Old browsers.** A TV mostly keeps the browser that it was sold with. So a program only uses what the first version of WebAssembly had. What comes with Rust has some newer instructions, and `cns` puts others in their place that do the same. If C of somebody else has any that it does
not know, building the program is an error. An `Int` becomes a number of JavaScript, as TVs from before 2022 cannot pass on 64 bits. That is exact up to 2^53, and a larger one stops the program.

**TVs.** With `[app]`, the folder also has a `config.xml` for Samsung and an `appinfo.json` for LG. Their tools do the rest.

### Android

**The compiler.** Zig knows Android, but has none of its headers and libraries. Google has them in [a package of 739 MB](https://developer.android.com/ndk/downloads). Of this, 4 MB are enough: the headers for C, lists of what is in four
libraries of the system, and two small helpers. They are open source, so they come with `cns`.

**The app** is a zip file: a description, the icon, the program as `libmain.so`, SDL, and a signature. `cns` writes it itself. The first app makes a key, and `cns` says where that is. Android only takes a newer version of an app if it is signed
with the same one. So keep a copy before you give an app to others.

**The window** comes from SDL. Android starts every app in Java, so SDL has a small part in Java that starts the program. Both parts have to be from the same version. That is the other reason why SDL comes with `cns`. If somebody leaves the app, SDL lets the program wait until they are back.

**Calls to C.** Java compares the address of a call with the end of its thread's stack. If it is below that, Java [refuses the call](https://android.googlesource.com/platform/art/+/refs/heads/main/runtime/art_method.cc), as if there were no room left.
The stacks of our tasks can be there, and SDL calls Java for some things. So for a call to C, a task changes to the thread's own stack. Nobody else can be there: [one thread](cores.md#c-and-raw-memory) runs all tasks that can get to C, and none of them can wait in the
middle of C.

**Files and certificates.** An app has a folder of its own, and starts in it. So a program writes its files as elsewhere, and nobody else sees them. The certificates that the system trusts are in another place than on Linux, and our library looks there.

### Windows

All C that `cns` writes compiles for Windows as it is, except for one line about a signal. What is the same for all programs has three parts that are only for Windows:

**The stacks of tasks.** Windows notes for each thread where its stack is, and looks there when it needs more memory and when an error ends calls. So whoever changes from one task to another has to change these notes too. Then Windows gives a
task memory as its stack grows, and many tasks need as little as elsewhere.

**What comes from outside:** Ctrl-C and a console that is closed end a service in order, as on Linux. For that, Windows calls a function in a new thread of the program. If the console is closed, it ends the program as soon as this function returns, so the function waits for the program.

**Waiting.** Windows only looks 64 times a second whose time has come, which saves power. So as long as a task waits for less than 100 ms, the program asks for 1,000 times.

Rust's own library knows the rest, such as names of files and arguments, which have another form there. `/` between folders works.

**An app** is the same program with two more parts. One is a file with the icon in eight sizes, the title and the version, which `cns` writes itself and Zig puts into the program. The other one is a small file in C that starts before the program. Windows gives an app no place to write to.
So if it was started in a terminal, this file looks for that. Otherwise it keeps what goes to stderr, and shows it in a window if the program ends with an error.

**`cns` itself** is made on Linux, as all programs for Windows are, and so are its tests. Windows only runs them. There, a program for this computer is the same as one with `--for windows-x86_64`: Zig compiles it, and the packed library is in `cns.exe`. So there is only one way to make it, and a compiler by Microsoft is not needed.
Most of the work was in what Windows does differently with files. A program cannot be written while it runs, so the old one gets another name first. And as Windows does not tell capital letters from small ones, `cns` looks at the real name of a file, so that a program also works on Linux.

## What I tried

At first, there was no phone, no TV and no Windows here. And without the parts of Rust for these systems, a few functions in C stood for our library.

**The game runs in a browser.** From the same source, with changes in the C of 3 functions, it has 42 KB, and `SDL3.js` has 60 lines. In Firefox, it prints the same as on Linux, and the pictures are the same except for the letters, which are the browser's own. A picture takes about 1 ms. As one page of 64 KB, it also runs in Chrome, and takes touches.

**A program with tasks, a channel and `cancel` does the same** as `cns run`, in Node. Nothing is left at the end. A task that waits keeps 144 bytes at most.

**Speed,** in ms, on this laptop. The pages are already those of the [first step](#steps), without the start of the program:

| | Native | As a page, in Node 22 | `cns run` |
|---|---|---|---|
| `bodies` | 5 | 17 | 141 |
| `fib` | 73 | 153 | 992 |
| `matrix` | 16 | 26 | 317 |
| `particles` | 23 | 69 | 517 |
| `sieve` | 36 | 105 | 487 |
| `stock` | 27 | 82 | 232 |
| `words` | 72 | 108 | 140 |

So in a browser, a program mostly takes two to three times as long as a native one, and with `cns run` three to ten times as long as in a browser. If it mostly works with texts and maps, all three are closer to each other.

**Zig builds for Android** with these few files. The program with tasks starts on this computer with Android's own C library, in an emulator, and does the same. So most tests need no phone. An app that a script of 100 lines has written passes the checks
of Google's own tools, `apksigner` and `aapt2`.

**Zig builds the game for Windows.** The `blocks.exe` only needs `SDL3.dll` and what each Windows 10 has. It runs fine on a PC with Windows.

## Choices

**The compiler lets functions return, and no other tool.** These are the ways to wait in a browser:

| | |
|---|---|
| The browser changes stacks (JSPI) | It came with [Chromium 137](https://developer.chrome.com/release-notes/137). The newest TVs have [130](https://developer.samsung.com/smarttv/develop/specifications/web-engine-specifications.html) and [132](https://webostv.developer.lge.com/develop/specifications/web-api-and-web-engine) |
| Asyncify, which changes the finished program | One more tool to install, and by [its own account](https://emscripten.org/docs/porting/asyncify.html), a program gets larger and slower by about half |
| `cns run` in the browser | Nothing to change in the compiler, but 3 to 10 times slower. A TV is slow already |
| **The compiler does it** | Nothing to install, and it costs nothing in functions that cannot wait |

**A small SDL for the web, and not all of it.** SDL can run in a browser, with [Emscripten](https://emscripten.org). That is another download of 308 MB, and at best it is for browsers [since Chromium 85](https://emscripten.org/docs/tools_reference/settings_reference.html), so for TVs since 2022.
Then sound and all else would work at once. A large game may want that, and `CC` can still name such a compiler. For ours, a file of 470 lines is enough, with the letters of SDL, touches and the remote control.

**`cns` writes the app itself.** With Google's tools, it would only have to call four programs. But whoever wants to make an app would first need almost 900 MB from Google, and Java. The newest part of such a file is the form of its signature, which came in 2016. Google's
tools can still check what `cns` writes. If Google changes something, we have to follow.

**Android 10, and only 64 bits.** Since Android 10, a program can [quickly find out](https://android.googlesource.com/platform/bionic/+/HEAD/android-changes-for-ndk-developers.md) which task it is in. It is from 2019. Google's shop asks for 64 bits
since that year too, and [on TVs since August 2026](https://android-developers.googleblog.com/2025/08/64-bit-app-compatibility-for-google-tv-android-tv.html).

**One folder for browsers, Samsung and LG,** as each only looks at its own file in there. Otherwise there would be three names after `--for`, for the same program.

**`[app]` in `common.toml`, and no option.** Whether a program is an app belongs to the project, and is the same each time that somebody builds it.

**Files for other systems have an archive of their own.** Together with `cns`, it was 23 MB, and would be about 40 MB with those that are still to come. Without them, the archive with `cns` has 9 MB, and most people who try the language do not need more. If the files are missing, `cns` says which
archive to load, and has the command that unpacks it.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts. The three systems do not depend on each other. The web comes first, as most of it has been seen to work, and as everybody can try the result with a link. Then Android can use the same
`[app]` and the same touches. Windows comes last, together with `cns` itself on Windows.

1. **Programs in a browser,** still without a window. *Done.* *Test:* all test programs that need no files, network or database do the same in Node as in the VM, and so do random ones with tasks, also if a task is stopped at any of its turns. Nothing is left at the end. Another program checks
   that no page has an instruction that is newer than the first version of WebAssembly. `tests/systems/run.sh web` does all of this, and so does GitHub for each push. One page was opened in Firefox, from a server and from the disk. The files for other systems have an archive of their own since this step.
2. **The game in a browser and on TVs,** with `[app]`, `SDL3.js`, touches and the remote control. *Done,* but nobody has tried it on a TV yet. *Test:* it draws the same pictures as on Linux. A page makes the same files as SDL there, byte for byte: the four pictures of the game, and one
   with all letters. Other tests use keys, a mouse, fingers and the remote control in what takes the place of a browser, and look at each event, at the game, and at how an app ends. Firefox has played it with real touches, in the shape of a phone and of a TV, with 60 pictures a second. An earlier
   form of it was played on a phone. It still needs somebody with a TV by Samsung or LG.
3. **Programs for Android,** without a window. *Done.* *Test:* all test programs do the same as in the VM, with Android's own C library in an emulator. So do random ones, and the tests of the server, of the client with TLS and of SQLite. `tests/systems/run.sh android-arm64` does this, and so does
   GitHub for each push. That has found one mistake: `Env.get("PATH=/")` gave the value of `PATH`, as the C library there stops reading at the `=`. Another test has a script in the place of Zig, and looks at each error and at libraries for other systems.
   On a phone with Android 15, 143 of the test programs do the same too. A request with HTTPS trusts the certificates there, a server with SQLite answers this laptop, and a calculation in 16 tasks takes 0.7 s on 8 cores instead of 3.0 s on one.
4. **The game as an app.** *Done,* but nobody has tried it on a TV with Android yet. *Test:* Google's tools accept it, and find in it what `common.toml` says: `tests/systems/app.sh` asks them, here and on GitHub. Other tests read the file themselves, check its signature, and look at what happens if SDL or
   the key is missing or damaged. On the phone, a task draws the four pictures of the game, and they are the same as on Linux, byte for byte. C is always on the stack that Java knows, also if a task calls it. Files, the network and 100,000 calls inside of each other work there, and an error is in the log with its line.
   If a setting of the phone changes, the app goes on. At first, that ended it without a word, as Android starts an app again that does not say it can go on. The app has 3.6 MB, and starts in less than a second.
5. **Programs for Windows,** without a window. *Done.* The game of the next step was played on a PC with Windows 11, and the other programs have only been started in Wine so far. *Test:* all test programs do the same as in the VM, in [Wine](https://www.winehq.org). So do random ones, also on several cores and if a task is stopped at any of its turns, and the tests of the server, of the client with TLS and of SQLite.
   An error in a request ends only that one. Ctrl-C and a closed console end a service in order, and a library in C comes next to the program. `tests/systems/run.sh windows-x86_64` does all of this, and so does GitHub for each push. That has found one mistake: no file could be opened as a database, as Windows only puts something on the
   disk for somebody who may also write into the file. GitHub starts three of the programs on a real Windows, if somebody runs the workflow `release.yml` by hand.
6. **The game on Windows.** *Done.* It was played on a PC with Windows 11, where it has its icon. *Test:* in Wine, it draws the same pictures as on Linux, byte for byte. A small program starts another app as if somebody had clicked on it. It finds the title, the version and each size of the icon in the file,
   and after an error a window with the report, also if that is very long, or if a task has used up its stack. If the app ends well, or if somebody else can read the error, there is no window. `tests/systems/run.sh windows-x86_64` does this, and GitHub does it on a real Windows too, with `release.yml`. Another test has a script in the place of Zig, and looks at what the linker gets and at what
   happens if SDL is missing. The game has 1.0 MB, and SDL 2.9 MB.
7. **`cns` itself on Windows.** *Done,* but so far, it has only run in Wine. The goal of 0.6 did not need this. But most people have Windows, and can now try the language there, with nothing else than Zig for native programs. *Test:* the tests of `cns` pass in Wine, and GitHub runs them on a real Windows for each push. Left out are those
   that need what Windows does not have, such as a script in the place of the C compiler. `release/try-windows.sh` unpacks the archive as somebody does who has just loaded it. It runs and builds programs, starts a new project, makes the game, and makes programs for the other systems. GitHub does that too, before there is a new version.

## Not known yet

- **Whether it works on TVs by LG.** LG does not say anything about WebAssembly. Its TVs since 2020 have a browser that is new enough, but somebody reports that [it did not work on one](https://forum.webostv.developer.lge.com/t/is-web-assembly-supported/3026). Samsung [says](https://developer.samsung.com/smarttv/develop/extension-libraries/webassembly/overview.html) that all of its TVs since 2020 can do it.
- How fast a TV is. The game has 16 ms for each picture, and needs 1 ms on this laptop.
- How deep calls can go in the browser of a TV. A program cannot look how much of the stack is left there. It only learns that it was too much.
- Which TVs with Android have a system of 32 bits, and whether anybody needs them.
- Whether Wine does all of this as Windows does. That is why GitHub also starts the programs.
