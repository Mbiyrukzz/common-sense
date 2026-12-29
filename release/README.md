# cns-lang

This is a preview of `cns`, the command for cns-lang, the Common Sense language. Anything can still change, so it is for trying things out, and
not for what others rely on.

| File | For |
|---|---|
| `cns-...-linux-x86_64.tar.gz` | Linux with a processor by Intel or AMD |
| `cns-...-linux-arm64.tar.gz` | Linux with an ARM processor with 64 bits |
| `common-sense-....vsix` | VS Code: colours, mistakes while typing, formatting and tests |

Linux has to be from 2022 or newer, such as Ubuntu 22.04, Debian 12 or Fedora 36. `ldd --version` should say 2.35 or more.

## Install

`cns` is a single file. Unpack the archive, and put it where your system looks for programs:

```
tar -xzf cns-*.tar.gz
mkdir -p ~/.local/bin
cp cns-*/cns ~/.local/bin/
cns --version
```

If there is no `cns` after that, `~/.local/bin` has to be added to the variable `PATH`. To remove it, delete the file.

`SHA256SUMS` shows whether a download is complete, with `sha256sum --check --ignore-missing SHA256SUMS`.

In VS Code, the extension needs this `cns` for all but the colours. To install it: `code --install-extension common-sense-*.vsix`.

## First program

```
cns new hello
cd hello
cns run
cns test
```

The [tutorial](https://github.com/Mbiyrukzz/common-sense/blob/HEAD/docs/tutorial.md) goes on from there, and builds a service with a database.

`cns help` lists all commands. Only `cns build --native` needs something else, a C compiler: `sudo apt install gcc` or
`sudo dnf install gcc`.

## Licences

cns-lang is under the MIT licence or the Apache License 2.0, whichever you prefer. The folder `licences` has those of the
libraries in it. A native program contains `cns-runtime` and some of these libraries. If you give one to others, `LICENSE-MIT` and that folder have to go along.
