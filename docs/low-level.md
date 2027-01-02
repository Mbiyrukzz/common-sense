# The low-level part

*Status: approved. The [steps](#steps) say what is implemented. [Constants](language.md#constants) came before them.*

Version 0.5 of the [roadmap](roadmap.md#05-the-low-level-part) is for programs that talk to something other than files, the network and
databases: a graphics card, a library in C, or the processor itself. It is done when there is a small 2D game for Linux, and a small kernel that
starts in an emulator. This document says what the language needs for both, and in which order to build it. [Choices](#choices) gives the reasons.

## What it is about

Three rules come from the roadmap, and all below follows from them:

1. **Whoever does not need this never sees it.** A service has no small numbers and no pointers, and no error speaks of them.
2. **What can harm the memory is marked, and has to be allowed.** That is C and raw memory. Everything else here is as safe as the rest of the language.
3. **The VM stays.** Mistakes are found there, with `--seeds`. What cannot run in it is kept small.

| | In the VM | Needs `unsafe` |
|---|---|---|
| [Functions as values](#functions-as-values) | yes | no |
| [Small numbers](#small-numbers), and operations on bits | yes | no |
| [Bytes](#bytes) | yes | no |
| [Arrays and fixed layout](#arrays-and-fixed-layout) | yes | no |
| [Calls to C](#calls-to-c) | no | yes |
| [Raw memory](#raw-memory) | yes, simulated | yes |
| [Programs without a system](#programs-without-a-system) | all but what is raw | only for devices |

## Functions as values

```
fn twice(n: Int) -> Int { return n * 2 }

fn each(numbers: List<Int>, change: fn(Int) -> Int) -> List<Int> {
    var all: List<Int> = []
    for number in numbers { all.push(change(number)) }
    return all
}

let doubled = each([1, 2, 3], twice)    // 2, 4 and 6
```

- The name of a function, without parentheses, is a value. Its type says what it takes and gives, with `mut` and `take`: `fn(mut Game, Int) -> Bool`.
- It is copied, like an Int. It can be in a List, in a field, or be a constant. There is no `==` for it.
- **There are no functions without a name,** and none that remember variables from around them. What it needs is passed on.
- What it does counts for whoever names it, as with the methods of a trait. A package that is only given a function needs no effect for it.
- A query that is put together by such a function counts as not checked, as with any other function.

## Small numbers

`Int8`, `Int16`, `Int32`, `UInt8`, `UInt16`, `UInt32`, `UInt64` and `Float32`. `Int` and `Float` stay what they are, with 64 bits, and are what everybody uses who has
no reason for another one.

```
let red: UInt8 = 200
let sum = red + 55           // 255, a UInt8
let more = red + 56          // stops: overflow
let wide = to_int(red) + 56  // 256, an Int
```

- They calculate like Int: with numbers of the same type only, and what does not fit stops the program.
- A number in the source takes the type that is needed there. `let red: UInt8 = 256` is an error of the compiler.
- `to_uint8(n)` and the others like it stop if the number does not fit. `UInt8.low(n)` takes only the lowest 8 bits.
- Whoever wants to go around at the end says so: `a.wrapping_add(b)`, `wrapping_sub` and `wrapping_mul`, also for Int.
- A `Float32` is rounded after each step, as the processor does it. So it is the same in the VM.

For all whole numbers, also Int:

| | |
|---|---|
| `a & b`, `a \| b`, `a ^ b`, `~a` | both, one or both, only one of them, and the opposite |
| `a << n`, `a >> n` | moves the bits. Those that leave are gone. With a sign, `>>` keeps it. An `n` that is not from 0 to the size of the type stops the program |

**These do not mix with others without parentheses.** `flags & 4 == 0` means something else in C than it does in Python, and is an error here.

## Bytes

`Bytes` is to a file what String is to a text: it never changes, and is passed on without a copy.

```
let image = File.read_bytes("logo.png")?
print("${image.len()} bytes, the first is ${image[0]}")
return http.bytes(200, "image/png", image)
```

- `image[0]` is an **Int** from 0 to 255. `slice`, `+`, `==` and `starts_with` are as for a String.
- `text.to_bytes()`, and `bytes.to_text()`, which is `None` if it is no UTF-8.
- To change bytes, `bytes.to_list()` gives a `List<UInt8>`, and `list.to_bytes()` goes back.
- They work for files, for requests and answers over HTTP in both directions, and for columns such as `blob` and `bytea`. So uploads and images are
  possible, which [HTTP](http.md) has left for later so far.
- In JSON there is no such thing. There, a program decides itself how to write them.

## Arrays and fixed layout

```
const WIDTH = 80

var line: Array<UInt8, WIDTH> = Array.filled(32)
line[0] = 65
print(line.len())    // 80
```

- The size is a number or a constant, and a part of the type. It never changes.
- `line[80]` is an error of the compiler. `line[i]` is checked while running, as in a List.
- `[1, 2, 3]` is an array where one is needed. `for` works as with a List.
- An array of values that are copied is copied too, can be in a `Plain` struct, and can be a constant. The table of a game's tiles is one.

`Layout` says that a struct looks in memory exactly as it is written:

```
struct Header: Layout {
    kind: UInt16
    flags: UInt16
    size: UInt32
}

let header = Header.from_bytes(bytes, 0)?    // None if there are too few
print("${header.size} of ${Header.SIZE}")    // SIZE is 8
```

- The fields are small numbers, Int, Float, arrays of these, and other structs with `Layout`. All of them are `Plain` as well.
- They are in this order, and each begins where C would have it. **If that leaves a gap, it is an error,** which says how to fill it: `gap: Array<UInt8, 2>`.
- `header.to_bytes()` goes back to Bytes, and works for arrays of these as well.
- The lowest byte comes first, as in all processors that the roadmap names. For the other way, as in network formats, there is `swap_bytes()`.

## Calls to C

```
extern "SDL3" {
    fn SDL_Init(flags: UInt32) -> Bool
    fn SDL_CreateWindow(title: String, width: Int32, height: Int32, flags: UInt64) -> Pointer<Window>
    fn SDL_RenderFillRect(renderer: Pointer<Renderer>, rect: Rect) -> Bool
    fn SDL_PollEvent(event: mut Event) -> Bool
}

struct Rect: Layout { x: Float32, y: Float32, width: Float32, height: Float32 }

pub fn fill(screen: Screen, rect: Rect) {
    let _ = unsafe { SDL_RenderFillRect(screen.renderer, rect) }
}
```

- `extern` names a library, or a C file of the project: `extern "sound.c"`. `cns` needs no headers. It finds the library as the system does, also without the package for
  developers, and says so if there is none.
- **C believes what stands here.** A wrong type can harm the memory, so each call is in `unsafe { ... }`. That is all that `unsafe` does: it marks a place. Within it, the
  same is checked as everywhere else.
- A struct with `Layout` and an array are passed as a pointer, and with `mut`, C can change them. A String gets a zero at its end, and stops the program if there is one in it.
- A function can be passed too, for libraries that call back. An error in it stops the whole program. So does a call from another thread, as nothing here is made for that.
- `extern` is only special at the start of a line, in front of a text. A variable can still have this name.

**It is an effect.** Whoever has `unsafe` in it, also far below, has the effect `raw`. A package needs `allow = ["raw"]` for it. `cns effects` shows where it is.

**It is only in native programs.** In the VM and in simulated runs, such a call stops the program and says why. So a game has its rules in one module, and what draws them in
another. The rules run in `cns test`, with any seed.

`cns run --native` builds a program and starts it. This is what one uses while writing a game. It asks the C compiler for less than `cns build --native` does, so it is
ready sooner, and the program is slower.

## Raw memory

It comes with `import std/raw`, so nobody finds these names by accident.

```
import std/raw

let screen: Pointer<UInt16> = raw.at(0xb8000)
unsafe { screen.write(3, 0x0741) }
```

| | Needs `unsafe` |
|---|---|
| `raw.at(address)`, `pointer.address()`, `pointer.plus(n)`, `==` | no |
| `pointer.read(n)`, `pointer.write(n, value)`: the `n`th from there | yes |
| `raw.copy(from, to, n)`, `raw.fill(to, value, n)` | yes |
| `raw.allocate<T>(n)`, `raw.free(pointer)` | yes |
| `pointer.read_bytes(n)`, `pointer.write_bytes(bytes)`: a copy of what is there, and back | yes |

- What a pointer refers to has `Layout`, or is a number. So nobody can write over the count of references of a List.
- **Each `read` and `write` happens, in this order.** The C compiler can leave none out, so devices work without another word for them. `copy` and `fill` are for large areas,
  and as fast as in C.
- **In the VM, each access is checked:** what is not there, was freed, or was never written stops the program, and so does a number at an address that does not fit its size.

Two things are different from the first version of this design:

- There is only one `Pointer<T>`, for C and for raw memory. So a program can look at what C gives it, without another word for that.
- `raw.pointer_to(mut list)` is gone. In the VM, the elements of a List are not in memory as C has them, so there would be nothing to point to, and natively the place changes whenever the List grows. `read_bytes` and
  `write_bytes` copy instead. C gets an Array without a copy.

## Programs without a system

```
[package]
name = "tiny"
system = "none"
memory = "16 MiB"
```

`cns build --native` makes a file from this that QEMU can start. The first is for processors by Intel and AMD with 64 bits. The part that starts the processor is
in `cns`, so a small kernel needs no assembly of its own.

- **It is the same language,** with Lists, Strings, tasks and channels. They get their memory from the area that `memory` names. If that is used up, the program stops as it does today,
  with the active calls.
- **There are no files, network, databases, environment or input.** The compiler already knows who uses them, by their [effects](effects.md), and shows the way there:
  `main > report.save > File.write`.
- `print`, and the text when it stops, go to the serial port, until the program names a function of its own for that.
- `import std/bare` has what only such a program can do: ports of the processor, interrupts, and halting.

### Interrupts

**An interrupt wakes a task.** No code of the program runs while another part of it is in the middle of something.

```
import std/bare

fn keyboard(keys: Channel<UInt8>) {
    while true {
        bare.wait_for(bare.Line.Keyboard)
        keys.send(unsafe { bare.read_port(0x60) })
    }
}
```

- `cns` itself has the function that the processor calls. It notes the interrupt, keeps this line quiet, and ends the turn of the task that is running. That happens at its next call
  or loop iteration.
- The line stays quiet until somebody waits for it again. If it came before that, `wait_for` returns at once. So none gets lost between two rounds.
- `sleep` and time limits work, as the timer is one of these interrupts.
- **In the VM, they come at random moments,** with each seed at others. What a device answers there is a function of the test. So `cns test` can try a driver a thousand times, without
  an emulator.

This finds the mistakes from the [list](roadmap.md#mistakes-to-find): two keys come before anybody looks, the timer comes in the middle of a change, or something is
read before it is there.

## What it does not do

- **Programs that are protected from each other.** The two programs of the small kernel are tasks: both calculate without end, and both go on. Each with memory of its own, as in a
  real operating system, is a project for itself.
- Functions that remember variables, threads, inline assembly, bit fields, and C functions with any number of values, such as `printf`.
- Reading C headers. Whoever uses a library declares what they need of it.
- Programs in C that use a library in cns-lang. This comes with Android, in 0.6.

## What I measured

I tried the two parts that could fail, with the C that `cns` writes today. Only the edge was written by hand.

**A kernel.** The C of three programs went into it as it is, with 160 lines of C and assembly for the start, the serial port, the keyboard and the timer. In QEMU:

- Lists, Strings, structs and Floats work. A wrong position in a List stops the program with the active calls and their places in the source.
- Two programs that never end took turns 1,404 times in less than 4 seconds, while keys were answered. None of the Floats was wrong afterwards.
- Rust without its standard library works there too, with text, Floats and a map. So the library beneath the language does not have to be written again.
- All of it, with that Rust, is a file of 72 KB.

**A game.** The same C calls SDL 3, without a header of it. On this laptop, SDL needed 4 ms from the start to the first picture, and 0.2 ms for each with 1,000 boxes. That was without a
screen, so a real window will take longer.

**The graphics card.** With SDL, no new part of the language is needed for it, as SDL uses the card to draw. On a laptop with an Intel HD Graphics 620, 20 layers with the size of the screen (1920 × 1080), all half transparent and moving, took 23 ms for each picture. That is 1.2 ms for a layer. Blending
one of them in cns-lang itself takes 15 ms. To give the card a whole new layer took 4 to 6 ms. So a program draws something once, and the card moves it and puts it together. Calling Vulkan without SDL would need C that gives functions, and structs with functions in them. So far, nobody needs that.

**From a change to a program that is built,** for `examples/caves`, after a change in its largest file with 314 lines:

| | Time |
|---|---|
| `cns build --native`, all of it | 0.97 s |
| of these, `cns` itself | 0.01 s |
| GCC with `-O2`, for this file | 0.86 s |
| GCC with `-O1` | 0.49 s |
| GCC with `-O0` | 0.25 s |
| Putting it together | 0.10 s |

So `cns run --native` uses `-O1`, which makes this about 0.6 s. For the game, it is less than half a second from a change in any file to the first picture, and 0.7 s when nothing is there yet. `cns build --native` stays with `-O2`. Files should stay below 500 lines for that.

**Small numbers in the VM.** 20 million rounds of a loop that only adds take 0.40 s, and 0.55 s with a comparison after it. A check for a small number costs at most that. Int
stays as fast as it is.

## Choices

**What does not fit stops the program, also in a `UInt8`.** In C, `200 + 100` is 44. That is right for a checksum, and a mistake for nearly everything else. Whoever wants it writes
`wrapping_add`, and then everybody sees that it is meant.

**`bytes[0]` is an Int.** With a `UInt8`, `bytes[0] * 256 + bytes[1]` would stop the program, and whoever reads a small file in a service would have to know why. This way, `Bytes` does not
need small numbers.

**Signs for operations on bits, and not words.** `a.and(b).shift_left(3)` would be new to all who write such code. What is dangerous about the signs is only their order, and that is an error
here.

**An array is copied, though a List is not.** Its size is in the type, so everybody can see what a copy costs. And a table as a constant is what a game and a kernel need most.
In the VM, and where a function only reads it, nothing is copied.

**A gap in a `Layout` is an error.** C leaves it there without a word, and what was in memory before then gets into files and over the network. That has been a security
problem many times.

**No C in the VM.** It would need `unsafe` code in the part that is safe today, or another library. And a mistake in C could then harm the tool that is meant to find mistakes. Above
all, a run with C in it cannot be repeated.

**`unsafe` for each call to C, and not only once.** A line in `common.toml` is enough to allow it. But whoever looks for a mistake in memory wants to see the ten places where it can be.

**An interrupt wakes a task, and runs nothing at once.** Usually, it calls a function in the middle of anything. This function must then not use a List, wait, or read what is just being changed, and
whoever forgets that has a mistake that shows once a month. Kernels such as seL4 and Minix hand an interrupt on to a task as well. The price is some time. A task ends its turn within
one step, but a long call to C, or sorting a large List, has to finish first. For audio and motors that can be too late, and those need C at this place.

**Pointers that always do what is written.** C has `volatile` for that, and forgetting it is a mistake that only shows with optimization. Loops over pixels would be faster without it, but for these there are arrays, `copy` and `fill`.

**Two levels of optimization, though [native programs](native.md#choices) have one.** With `-O1`, programs took up to 2.3 times as long. But they were ready in two thirds of the time, and somebody who
moves a wall and looks again wants that. What is passed on to others always comes from `cns build`.

**C gives no pointers that can be nothing, unless the declaration says so.** In C, each pointer can be `NULL`, and the header does not tell. Here, `Pointer<Window>` promises that something is there, and that is
looked at once, when it arrives. Otherwise the mistake would show later, in another place, and as a crash.

**What C gets is only there during the call.** A String could stay in memory for as long as somebody has it, but C would not count as somebody. The rule that nothing stays is the only one that
can be said in one sentence.

**SDL for the game, and not our own window.** It runs on everything that the roadmap names. It is only used by the example, and is not a part of `cns`.

## Steps

Each is finished with its tests and a part in the language reference before the next one starts. 1 to 4 are useful for services too.

1. **[Functions as values](language.md#functions-as-values).** *Done.* *Test:* random programs that call through values do the same in the VM and natively, and effects are found through them.
2. **[Small numbers, `Float32` and bits](language.md#small-numbers).** *Done.* *Test:* random calculations of all types are the same as constants, in the VM, natively, and in Rust.
3. **[Bytes](language.md#bytes):** files, HTTP and databases, in real and simulated runs. *Done.* *Test:* all 256 bytes arrive as they were, everywhere. An image goes through a service and SQLite, PostgreSQL and MySQL.
4. **[Arrays](language.md#arrays) and [`Layout`](language.md#layout).** *Done.* *Test:* random structs have the same size and places as in C, as GCC sees them.
5. **[Calls to C](language.md#calls-to-c), `unsafe`, the effect `raw`, and [`cns run --native`](language.md#native-programs).** *Done.* *Test:* a C file gets and gives back values of all types. **The game:** its rules run with 1,000 seeds, and SDL draws it
   without a screen, so that its pictures can be compared. A change to it shows in less than a second.
6. **[Raw memory](language.md#raw-memory).** *Done.* *Test:* random programs write, copy and read values of all types, in the VM and natively, and C looks at the same memory. A device that notes each access sees all of them once, in order,
   and with the right size. In the VM, each kind of mistake stops the program.
7. **[Programs without a system](language.md#programs-without-a-system). The kernel:** they start in QEMU, with Lists, Strings and tasks. Interrupts and ports: `examples/tiny` answers the keyboard, and two programs that never end take turns. *Done.* 150 test programs do the same there as in the VM. A script presses keys and reads the
   screen. The driver runs with 1,000 seeds, and four mistakes that a test puts into it are found.

   Different from above: in the VM, the device is not a function, but a type with the trait `bare.Device`, as it has to remember what it has sent. The task that waited for an interrupt gets the next turn, before all others. And an error is also shown by the
   function that the program has named for `print`.

## Not known yet

- How much memory a `List<UInt8>` may take in the VM, where each element has 8 bytes. In native programs, it is 1 byte. If a program needs a large one in the VM, it can get a form of its own there.
- Whether macOS lets a program open a window. It wants that from the first thread, and a program runs in another one, for its stack.
- Whether sound works without a function that SDL calls from another thread. SDL 3 can also be given the sound piece by piece.
- Whether the kernel starts on a real computer. That needs a program such as GRUB, and I can only try it in QEMU.
