# Building for another system

*Status: approved. The [steps](#steps) say what is implemented.*

Today, `cns build --native` makes a program for the computer that it runs on, and only for that. This is a problem in two cases:

- **The program is for another kind of computer:** a server or a small board with an ARM processor, and later Windows, a phone or a TV. Then one needs such a computer to build on, and for a phone or a TV, that is not even possible.
- **The program is for an older one.** A program that was built on Fedora 45 needs functions that came with version 2.38 of the system's C library. Ubuntu 22.04 has 2.35, and Debian 12 has 2.36. So it does not start there.

This is the second part of version 0.6 of the [roadmap](roadmap.md#06-more-systems-and-all-cores). [Windows and Android](#what-comes-after-this) build on it, and get their own document.

## For whoever writes programs

```
cns build --native --for linux-arm64
```

This makes the same program as before, but for Linux with an ARM processor. The source does not change. These are the systems at first:

| | For |
|---|---|
| `linux-x86_64` | Linux with a processor by Intel or AMD: most servers and laptops |
| `linux-arm64` | Linux with an ARM processor: servers with ARM, the Raspberry Pi from version 3 on with a system of 64 bits |
| `macos-arm64` | Macs since the end of 2020, once somebody has [tried it](#not-known-yet) |

Since then, `web`, `android-arm64` and `windows-x86_64` have joined them, see [Windows, Android and TVs](windows-android-tv.md).

- **Programs for Linux start on every one since 2018:** they need version 2.28 of the C library, or a newer one. That goes for `--for linux-x86_64` on Linux too. So this is how to build what is passed on to others.
- **Without `--for`, all stays as it is.** The program is for this computer, and the C compiler of the system makes it.
- **It needs Zig.** That is another language, but `zig cc` is also a C compiler that can build for all of these systems, and brings what each of them needs. It is one download of 57 MB. If it is missing, `cns` says so and how to install it.
- **The program cannot run here if it is for another processor.** So `cns run` has no `--for`. The tests of a program run as before, on this computer.
- **What a program does is the same everywhere.** Numbers have the same size, calculations give the same result to the last digit, and the order of a Map is the same.

### Libraries in C

[C files](language.md#calls-to-c) next to the source are compiled for the other system like the rest. A library such as SDL has to be there for that system, and those on this computer are for this one. So one says where they are:

```
cns build --native --for linux-arm64 --libraries sdl/arm64
```

The folder has files such as `libSDL3.so.0`, as they come with the library or from the other computer. If one is missing, or is for another system, the error says which one, and which system it is for. The library does not become a part
of the program, so it has to be on the other computer too.

### Programs without a system

These stay as they are: they run on computers with a processor by Intel or AMD, and are built on Linux with such a one. `--for` with them is an error.

## How it works

Three things in a native program depend on the system. Two of them are there already.

**The C that `cns` writes** is the same for all. The few places that differ, such as changing from one task to another, ask the compiler which system it builds for. Those for ARM and macOS were written with [native programs](native.md#steps).

**The compiler** is `zig cc` with the name of the system. It is Clang with the headers and libraries of each system, and can be told which version of the C library to expect. If `CC` is set, `cns` takes that instead, such as `CC=aarch64-linux-gnu-gcc`. It asks the compiler what it builds for, so that
a wrong one gives an error, and not a program that does not start.

**Our library** has files, HTTP, databases and all else that is written in Rust. It is one file of 18 MB for each system, or 5 MB compressed. `cns` has the one for its own system inside. The others are files next to it, from an archive of their own:

```
cns-0.2.0-linux-x86_64/
    cns
    systems/linux-x86_64.a.gz      for Linux since 2018
    systems/linux-arm64.a.gz
    systems/macos-arm64.a.gz
    systems/android-arm64.a.gz
    systems/android/               what Zig does not have for Android: headers and more by Google
    systems/android/sdl/           SDL, which is in every app
    systems/windows-x86_64.a.gz
    systems/windows/sdl/           SDL, which goes next to a program
    systems/web.a.gz               for browsers
    systems/SDL3.js                only for those who want to change it, as `cns` has it inside
```

The library and the C of a program have to fit together exactly. So `cns` and each of these files know from which source they were made, and one from another version is an error.

The library inside of `cns` is smaller, as the linker of GCC has left out half of it. The one that comes with Rust, which knows all processors, did that too. But then it also left out the table that says how to end the calls of a task.
Everything worked, until an error in one request ended the whole server. So these are libraries as the compiler makes them. What a program does not need is left out when it is linked, so programs are not larger.

Whoever builds `cns` from source gets none of them, as that takes a compiler for each system. `release/system.sh linux-arm64` makes one, with Rust and Zig. For Android, `release/android.py` first takes the folder out of a package by Google, and loads only 4 MB of it.

**What was compiled is kept** as today, for each system apart.

**Libraries of others** are only looked at, except for those [in JavaScript](language.md#libraries-in-javascript), which become a part of the page. `cns` reads in the file which system it is for, as its name does not say so. One for Alpine is for another system too, as that has no glibc. One for Android has a note in it that says so. The linker then looks for the
functions that the program calls, and writes the name of the library into the program. It does not look for what the library needs itself. That only has to be there when the program runs, and can come with a newer Linux.

The linker gets this one file, and not the folder. So one can name a folder with everything of another computer, such as its `/usr/lib/aarch64-linux-gnu`. Otherwise, a linker could also take the C library from there, and the program would need a Linux that is as new.

**Looking up names** takes two more libraries on a Linux from before 2021, with glibc up to 2.33. The C library loads them at the first lookup. If the program then has no room for another open file, that fails, and is never tried again: a service would
not find any other computer until somebody starts it again. So a program that uses HTTP, or a database on a server, loads them at its start.

**Programs for macOS** need two libraries by Apple to find out whose certificates the system trusts. What is in them is listed in files that only come with Apple's own tools. So `cns` has two lists of its own, with the 21 names that our library
needs. Zig has what else a program calls there, and signs it, as Macs start nothing without a signature.

## Choices

**Zig, and not a compiler for each system.** These are the ways that I found:

| | What one installs | What it can build for |
|---|---|---|
| GCC for another system | One package for each | On Ubuntu, Linux and Windows. On Fedora, only kernels for ARM, as it comes [without a C library](https://packages.fedoraproject.org/pkgs/cross-gcc/gcc-aarch64-linux-gnu/) |
| Clang | One package, and the headers and libraries of each system from somewhere else | Everything, once one has these |
| Building in a container for the other system | Podman or Docker, and an image of some 100 MB for each | Linux. For another processor, everything runs in an emulator, which takes many times as long |
| **Zig** | One download of 57 MB | Linux, macOS and Windows |

Zig is not at version 1.0 yet, and may change how `zig cc` works. So `cns` says with which versions it was tried, and `CC` remains as a way without it.

**`cns` does not download Zig by itself.** Nobody expects a compiler to load 57 MB, or to run a program that it has loaded. A message with the right command is enough.

**The libraries are in an archive, and `cns` does not download them either.** So building works without a network, and there is no question of whether a file is the right one and who has made it. Each system needs about 5 MB, so they are not in the archive with `cns`, as most people who try the
language do not need them. If they are missing, `cns` has the command that unpacks theirs. All of them inside of `cns` would be the simplest for whoever downloads it. But then nobody could build `cns` from source without compilers for all systems.

**An old C library, and not a program without any.** With another C library, `musl`, a program could contain all that it needs, and would also start on Alpine and in an empty container. But then it could not use libraries of the system, such as SDL, and there would be two kinds of programs for
Linux to explain. Nearly all servers have the usual one. If people ask for this, it can become another name after `--for`.

**Names, and not the ones of compilers.** GCC, Rust and Zig call the same system `aarch64-linux-gnu`, `aarch64-unknown-linux-gnu` and `aarch64-linux-gnu.2.28`. The names here are those that the downloads of `cns` already have.

## Clang and GCC

All tests of native programs pass with Zig 0.17.1, which has Clang 22 in it. Only those that need a server with PostgreSQL or MySQL have not run with it yet. No C that `cns` writes had to change for that, and the values are the same everywhere. `cns` tells Zig two things that GCC does by itself:

- **For which processors a program is.** Otherwise, Zig uses all that the one in this computer can do. A program that was built on a new laptop would stop with an illegal instruction on an older one.
- **To add a library** that ends the calls of a task after an error. It becomes a part of the program.

The programs of [native.md](native.md#what-i-measured) are about as fast:

| | GCC 16 | Clang 22 |
|---|---|---|
| `fib` | 139 ms | 160 ms |
| `particles` | 59 ms | 44 ms |
| `matrix` | 29 ms | 22 ms |
| `bodies` | 12 ms | 10 ms |
| `sieve` | 77 ms | 82 ms |
| `stock` | 72 ms | 83 ms |
| `words` | 128 ms | 116 ms |

These include the start of the program and what it prints, and the computer had other work too. So only compare the two columns with each other. The programs are 1.0 MB large with Clang, and 0.8 MB with GCC.

## What comes after this

- **Windows:** Zig can build for it. But it changes between tasks, reserves memory and tells programs to stop in ways of its own, so our library has a part only for that now.
- **Android:** its headers and libraries only come from Google, in a package of its own. The few that a program needs are now with `cns`. So is SDL for the window, and `cns` makes the app itself.
- **Browsers and TVs:** WebAssembly cannot change from one task to another by itself, so that needs another way.

`--for`, the files for each system and the folder for libraries are made such that these only add names. [Windows, Android and TVs](windows-android-tv.md) has the plan for them, and says what is there.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts.

1. **Programs made with Clang do the same.** *Done.* Before, only GCC had made any. This is for this computer, so it needs no emulator. *Test:* all tests of native programs pass with `CC="zig cc"`, and the programs in [native.md](native.md) are about as fast. They are, see [above](#clang-and-gcc).
2. **`--for linux-x86_64` and `--for linux-arm64`,** with `release/system.sh`, and errors for everything that can be missing. *Done.* *Test:* all test programs do the same as in the VM, those for ARM in an emulator. A program that was made here starts on a Linux
   from 2018. `tests/systems/run.sh` does this with Ubuntu 18.10, for both processors: more than 160 test programs, random ones, the tests of the real server, of the client with TLS and of SQLite. Another
   test has a script in the place of Zig, and looks at each error. Nobody has tried a real computer with ARM yet.
3. **Libraries of others,** with `--libraries`. *Done.* *Test:* a program for ARM that calls a library, in the emulator. The right errors for one that is missing, or for another system. `tests/systems/run.sh` names the folder with
   all libraries of Ubuntu 18.10, and a program calls zlib there, for both processors. The game in `examples/blocks`, made with `--for linux-x86_64` and the SDL of this computer, draws the same pictures as without. SDL for ARM has not been tried.
4. **The archives have all systems,** also `macos-arm64`. *Done,* but nobody has started a program for macOS yet. *Test:* a program for each system, made on Linux from what is in the archive. `release/build.sh` makes two for each, one with a database and one
   that uses the network. GitHub starts those for ARM on such a computer, and those for macOS on a Mac. For that, somebody has to run the workflow by hand. Since browsers came, all systems are in [an archive of their own](#how-it-works).

## Not known yet

- Whether programs for macOS work at all. Everything for it is written, but there was never a Mac to try it on. From the outside, those that were made on Linux look right: they are for processors by Apple and macOS from version 11 on, have a signature, and only need
  libraries that each Mac has.
