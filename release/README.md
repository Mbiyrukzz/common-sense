# cns-lang

This is a preview of `cns`, the command for cns-lang, the Common Sense language. Anything can still change, so it is for trying things out, and
not for what others rely on.

| File | For |
|---|---|
| `cns-...-linux-x86_64.tar.gz` | Linux with a processor by Intel or AMD |
| `cns-...-linux-arm64.tar.gz` | Linux with an ARM processor with 64 bits |
| `cns-...-windows-x86_64.zip` | [Windows](#on-windows) from version 10 on, with a processor by Intel or AMD |
| `cns-...-systems.tar.gz` | [programs for others](#programs-for-others), together with one of the three above |
| `common-sense-....vsix` | VS Code: colours, mistakes while typing, formatting and tests |

Linux has to be from 2022 or newer, such as Ubuntu 22.04, Debian 12 or Fedora 36. `ldd --version` should say 2.35 or more. The programs that
`cns` makes also run on [older ones](#programs-for-others).

## Install

Unpack the archive into a folder of its own, and make a link to `cns` where your system looks for programs:

```
mkdir -p ~/.local/share/cns ~/.local/bin
tar -xzf cns-*-linux-*.tar.gz -C ~/.local/share/cns --strip-components 1
ln -sf ~/.local/share/cns/cns ~/.local/bin/cns
cns --version
```

If there is no `cns` after that, `~/.local/bin` has to be added to the variable `PATH`. The same commands install a newer version. To remove
it, delete the folder and the link.

`SHA256SUMS` shows whether a download is complete, with `sha256sum --check --ignore-missing SHA256SUMS`.

In VS Code, the extension needs this `cns` for all but the colours. To install it: `code --install-extension common-sense-*.vsix`.

### On Windows

Unpack the archive, and give the folder in it the name `cns`, in a place where it can stay. In PowerShell, this does both, and adds the folder to
the variable `Path`, so that each new terminal finds `cns`:

```
$place = "$env:LOCALAPPDATA\Programs"
Expand-Archive cns-*-windows-x86_64.zip $place
Rename-Item (Resolve-Path "$place\cns-*-windows-x86_64") cns
[Environment]::SetEnvironmentVariable("Path", [Environment]::GetEnvironmentVariable("Path", "User") + ";$place\cns", "User")
```

For a newer version, delete the folder `cns` first, and leave out the last line. Windows warns about programs by authors that it does not know. "More info" and then "Run anyway" start
them.

## First program

```
cns new hello
cd hello
cns run
cns test
```

The [tutorial](https://github.com/Mbiyrukzz/common-sense/blob/HEAD/docs/tutorial.md) goes on from there, and builds a service with a database.

`cns help` lists all commands. Only `cns build --native` needs something else, a C compiler: `sudo apt install gcc` or
`sudo dnf install gcc`. On Windows, that is [Zig](https://ziglang.org/download) 0.17.1, a folder that `Path` has to know too.

`cns new --godot island` makes a small game in 3D. It needs [Godot](https://godotengine.org/download) 4.8 too, a free engine for games. The
[language reference](https://github.com/Mbiyrukzz/common-sense/blob/HEAD/docs/language.md#games-with-godot) has more about that.

## Programs for others

A program by `cns build --native` starts on computers like yours. For all others, `--for` names the system:

```
cns build --native --for linux-arm64
```

| `--for` | Starts on |
|---|---|
| `linux-x86_64` | Linux since the end of 2018 with a processor by Intel or AMD |
| `linux-arm64` | the same with an ARM processor with 64 bits, such as a Raspberry Pi |
| `macos-arm64` | macOS from version 11 on, with a processor by Apple |
| `android-arm64` | Android from version 10 on. With `[app]` in `common.toml`, this makes an [app](https://github.com/Mbiyrukzz/common-sense/blob/HEAD/docs/language.md#apps-on-android) that one can install, and otherwise a program for `adb` |
| `windows-x86_64` | Windows from version 10 on, with a processor by Intel or AMD. With `[app]` in `common.toml`, this makes an [app](https://github.com/Mbiyrukzz/common-sense/blob/HEAD/docs/language.md#apps-on-windows) with an icon, and otherwise a program for the console |
| `web` | browsers since 2018, also on a phone. This makes a page, which nobody has to install. It can have a [window](https://github.com/Mbiyrukzz/common-sense/blob/HEAD/docs/language.md#windows-in-a-browser) with a game |

This needs [Zig](https://ziglang.org/download) 0.17.1 as the C compiler, and one more archive in the same folder as `cns`:

```
tar -xzf cns-*-systems.tar.gz -C ~/.local/share/cns --strip-components 1
```

On Windows, the folder is `"$env:LOCALAPPDATA\Programs\cns"`, and `tar` needs the whole name of the archive.

## Licences

cns-lang is under the MIT licence or the Apache License 2.0, whichever you prefer. The folder `licences` has those of the
libraries in it. A native program or a page contains `cns-runtime` and some of these libraries. If you give one to others, `LICENSE-MIT` and that folder have to go along.
What `cns` needs for Android is by Google and others, and their licences are in `systems/android`. An app also has [SDL](https://www.libsdl.org) in it, whose licence is in `systems/android/sdl`. For Windows, SDL is next to the program, and its licence is in `systems/windows/sdl`.
